//! Read-only views for the UI: pages of messages and local search.

use rusqlite::{OptionalExtension, ToSql};
use serde_json::{Value, json};

use crate::engine::{Inner, display_name, s};
use crate::error::{Error, Result};
use crate::keys;
use crate::outbox::FileMeta;

const COLUMNS: &str = "m.local_id, m.id, m.conversation_id, m.sender_user_id, m.outgoing, m.kind, m.body, m.reply_to, m.file, m.status, m.error, m.sent_at,
    COALESCE(CASE WHEN c.first_name='' AND c.last_name='' THEN c.profile_name ELSE c.first_name END, CASE WHEN m.sender_user_id='system' THEN 'NeoChat' ELSE '' END),
    COALESCE(c.last_name, ''), COALESCE(c.username, ''), m.poll, m.fwd, m.edited_at, m.mentioned, m.pinned_at";

impl Inner {
    /// Runs a message query; `me` is appended as the last positional parameter.
    pub(crate) fn query_messages(&self, cond: &str, args: &[&dyn ToSql]) -> Result<Vec<Value>> {
        let db = self.db();
        let me = keys::my_user_id(&db.conn)?;
        let n = args.len() + 1;
        let sql = format!(
            "SELECT {COLUMNS},
                (SELECT count(DISTINCT user_id) FROM receipts r WHERE r.message_id=m.id AND r.user_id<>?{n}),
                (SELECT count(DISTINCT r.user_id) FROM receipts r
                 WHERE r.message_id=m.id AND r.kind='read' AND r.user_id<>?{n}
                 AND EXISTS (SELECT 1 FROM conversations cv, json_each(cv.members) j
                             WHERE cv.id=m.conversation_id AND j.value=r.user_id))
             FROM messages m LEFT JOIN contacts c ON c.user_id=m.sender_user_id WHERE {cond}"
        );
        let mut params: Vec<&dyn ToSql> = args.to_vec();
        params.push(&me);
        let mut st = db.conn.prepare(&sql)?;
        let rows = st.query_map(params.as_slice(), |r| {
            Ok(Row {
                local_id: r.get(0)?,
                id: r.get(1)?,
                conversation_id: r.get(2)?,
                sender: r.get(3)?,
                outgoing: r.get::<_, i64>(4)? == 1,
                kind: r.get(5)?,
                body: r.get(6)?,
                reply_to: r.get(7)?,
                file: r.get(8)?,
                status: r.get(9)?,
                error: r.get(10)?,
                sent_at: r.get(11)?,
                sender_name: display_name(&r.get::<_, String>(12)?, &r.get::<_, String>(13)?, &r.get::<_, String>(14)?),
                poll: r.get(15)?,
                fwd: r.get(16)?,
                edited_at: r.get(17)?,
                delivered: r.get(20)?,
                read: r.get(21)?,
                mentioned: r.get::<_, i64>(18)? == 1,
                pinned: r.get::<_, i64>(19)? > 0,
            })
        })?;
        let rows: Vec<Row> = rows.collect::<std::result::Result<_, _>>()?;
        let mut out = Vec::with_capacity(rows.len());
        // Per conversation: (channel title when it is a channel, member tags).
        let mut convs: std::collections::HashMap<String, (Option<String>, Value)> = Default::default();
        let mut polls: Vec<(usize, String, Value)> = Vec::new();
        // The colour each person chose for their name, looked up once per page.
        let mut colors: std::collections::HashMap<String, String> = Default::default();
        let mut reactions: Vec<Value> = Vec::with_capacity(rows.len());
        for r in &rows {
            reactions.push(self.reactions_json(&db.conn, &r.id, &me)?);
        }
        let mut reactions = reactions.into_iter();
        for r in rows {
            let reply = match &r.reply_to {
                Some(rid) => db
                    .conn
                    .query_row(
                        "SELECT m.body, m.outgoing, COALESCE(CASE WHEN c.first_name='' AND c.last_name='' THEN c.profile_name ELSE c.first_name END,''), COALESCE(c.last_name,''), COALESCE(c.username,''), m.kind, m.sender_user_id FROM messages m
                         LEFT JOIN contacts c ON c.user_id=m.sender_user_id WHERE m.id=?1",
                        [rid],
                        |x| {
                            let name = if x.get::<_, i64>(1)? == 1 { "Вы".to_string() } else { display_name(&x.get::<_, String>(2)?, &x.get::<_, String>(3)?, &x.get::<_, String>(4)?) };
                            Ok((json!({"id": rid, "text": crate::markdown::mask(&x.get::<_, String>(0)?).chars().take(120).collect::<String>(), "sender_name": name, "kind": x.get::<_, String>(5)?}), x.get::<_, String>(6)?))
                        },
                    )
                    .optional()?
                    .map(|(mut quote, sender)| {
                        quote["sender_color"] = json!(colors.entry(sender.clone()).or_insert_with(|| crate::profiles::name_color_in(&db.conn, &sender)).clone());
                        quote["sender_user_id"] = json!(sender);
                        quote
                    }),
                None => None,
            };
            let file = match &r.file {
                Some(f) => {
                    let meta: FileMeta = serde_json::from_str(f)?;
                    // A view-once file that has been opened has no copy left to download here.
                    let downloaded = !meta.is_viewed() && self.data_dir.join("files").join(format!("{}.enc", r.id)).exists();
                    let (voice, circle) = (meta.is_voice(), meta.is_circle());
                    // The text of a voice message or circle is made on this device only; it never travels.
                    let transcript = if voice || circle { crate::store::kv_get_str(&db.conn, &format!("tr:{}", r.id))? } else { None };
                    Some(json!({"name": meta.name, "size": meta.size, "mime": meta.mime, "downloaded": downloaded,
                        "image": meta.is_photo(),
                        "thumb": if meta.is_viewed() { None } else { meta.thumb.clone() }, "width": meta.w, "height": meta.h,
                        "video": meta.is_video() && !circle, "duration": meta.duration,
                        "voice": voice, "circle": circle, "wave": if voice { meta.wave.clone() } else { None }, "transcript": transcript,
                        // Presentation marks of hidden media: "spoiler" is still blurred, "viewed" and
                        // "shot" are local facts about a view-once file, "once" is how it was sent.
                        // "hidden" is the sender's spoiler mark itself, open or closed here, so a client
                        // can animate the cover of a picture it has already opened.
                        "spoiler": meta.is_spoiler(), "hidden": meta.spoiler == Some(true), "once": meta.is_once(), "ttl_ms": meta.ttl_ms,
                        "viewed": meta.viewed == Some(true), "shot": meta.shot == Some(true)}))
                }
                None => None,
            };
            if !convs.contains_key(&r.conversation_id) {
                let info = db
                    .conn
                    .query_row("SELECT kind, title, tags FROM conversations WHERE id=?1", [&r.conversation_id], |x| {
                        Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?, x.get::<_, String>(2)?))
                    })
                    .optional()?
                    .unwrap_or_default();
                let channel = (info.0 == "channel").then(|| if info.1.is_empty() { "Канал".to_string() } else { info.1 });
                convs.insert(r.conversation_id.clone(), (channel, serde_json::from_str(&info.2).unwrap_or(json!({}))));
            }
            let (channel, tags) = &convs[&r.conversation_id];
            // Call log: {video, status, duration}; the text is its readable form.
            let call = (r.kind == "call").then(|| serde_json::from_str::<Value>(&r.body).unwrap_or(json!({})));
            if let Some(p) = &r.poll {
                polls.push((out.len(), r.id.clone(), serde_json::from_str(p).unwrap_or(json!({}))));
            }
            let sender_name = match channel {
                Some(t) => t.clone(),
                None if r.outgoing => "Вы".to_string(),
                None => r.sender_name,
            };
            let sender_color = if channel.is_some() { String::new() } else { colors.entry(r.sender.clone()).or_insert_with(|| crate::profiles::name_color_in(&db.conn, &r.sender)).clone() };
            out.push(json!({
                "local_id": r.local_id,
                "id": r.id,
                "conversation_id": r.conversation_id,
                "sender_user_id": r.sender,
                "sender_name": sender_name,
                "sender_color": sender_color,
                "sender_avatar_path": self.avatar_path(&if r.outgoing { crate::store::kv_get_str(&db.conn, "avatar")?.unwrap_or_default() } else {
                    db.conn.query_row("SELECT avatar FROM contacts WHERE user_id=?1", [&r.sender], |x| x.get::<_, String>(0)).optional()?.unwrap_or_default()
                }),
                "sender_tag": if channel.is_some() { json!("") } else { tags.get(&r.sender).cloned().unwrap_or(json!("")) },
                "channel": channel.is_some(),
                "spans": if r.kind == "text" || r.kind == "file" { json!(crate::markdown::spans(&r.body)) } else { json!([]) },
                "widget": if r.kind == "text" { crate::checklists::widget(&r.body) } else { None },
                "emoji_only": if r.kind == "text" { crate::social::emoji_count(&r.body).filter(|n| *n <= 3).unwrap_or(0) } else { 0 },
                "reactions": reactions.next().unwrap_or(json!([])),
                "outgoing": r.outgoing,
                "mentioned": r.mentioned,
                "pinned": r.pinned,
                "unread_mention": r.mentioned && !db.conn.query_row("SELECT EXISTS(SELECT 1 FROM receipts WHERE message_id=?1 AND user_id=?2 AND kind='read')", [&r.id,&me], |x| x.get::<_,bool>(0))?,
                "kind": r.kind,
                "text": match &call {
                    Some(c) => crate::calls::call_text(r.outgoing, c["video"] == true, c["status"].as_str().unwrap_or(""), c["duration"].as_i64().unwrap_or(0)),
                    None if r.kind == "undecryptable" => "Не удалось расшифровать сообщение".to_string(),
                    None if r.kind == "service" => crate::service::text_in(&db.conn, &me, self.tz_offset.load(std::sync::atomic::Ordering::Relaxed) as i64, &r.body),
                    None => r.body,
                },
                "call": call,
                "reply_to": reply,
                "file": file,
                "status": r.status,
                "fwd": r.fwd.map(|f| serde_json::from_str::<Value>(&f).unwrap_or(Value::Null)),
                "error": r.error.filter(|_| r.status == "failed"),
                "sent_at": r.sent_at,
                "edited": r.edited_at > 0,
                "delivered_count": r.delivered,
                "read_count": r.read,
            }));
        }
        drop(st);
        drop(db);
        for (i, id, poll) in polls {
            out[i]["poll"] = self.poll_json(&id, &poll, &me)?;
        }
        Ok(out)
    }

    pub fn message_json(&self, id: &str) -> Result<Value> {
        self.query_messages("m.id = ?1", &[&id])?.into_iter().next().ok_or_else(|| Error::Invalid("Сообщение не найдено".into()))
    }

    /// Newest-first page from the database, returned in chronological order.
    pub fn list_messages(&self, p: &Value) -> Result<Value> {
        let conv = s(p, "conversation_id")?;
        let before = p["before"].as_i64().unwrap_or(i64::MAX);
        let limit = p["limit"].as_i64().unwrap_or(50).clamp(1, 200);
        let mut v = self.query_messages("m.conversation_id = ?1 AND m.local_id < ?2 ORDER BY m.local_id DESC LIMIT ?3", &[&conv, &before, &limit])?;
        v.reverse();
        Ok(Value::Array(v))
    }

    /// Case-insensitive search over locally stored text (server search is impossible with E2EE).
    pub fn search_messages(&self, p: &Value) -> Result<Value> {
        let q = s(p, "query")?.trim().to_lowercase();
        if q.is_empty() {
            return Ok(Value::Array(vec![]));
        }
        let ids: Vec<String> = {
            let db = self.db();
            let conv = p["conversation_id"].as_str();
            let mut st = db.conn.prepare(
                "SELECT id, body FROM messages WHERE kind IN ('text','file','poll') AND (?1 IS NULL OR conversation_id=?1) ORDER BY local_id DESC LIMIT 5000",
            )?;
            let rows = st.query_map([conv], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            let mut ids = Vec::new();
            for row in rows {
                let (id, body) = row?;
                if body.to_lowercase().contains(&q) {
                    ids.push(id);
                    if ids.len() >= 200 {
                        break;
                    }
                }
            }
            ids
        };
        let mut out = Vec::new();
        for id in ids {
            out.push(self.message_json(&id)?);
        }
        Ok(Value::Array(out))
    }
}

struct Row {
    local_id: i64,
    id: String,
    conversation_id: String,
    sender: String,
    outgoing: bool,
    kind: String,
    body: String,
    reply_to: Option<String>,
    file: Option<String>,
    status: String,
    error: Option<String>,
    sent_at: i64,
    sender_name: String,
    poll: Option<String>,
    fwd: Option<String>,
    edited_at: i64,
    mentioned: bool,
    pinned: bool,
    delivered: i64,
    read: i64,
}

#[cfg(test)]
mod tests {
    #[test]
    fn read_count_is_current_members_only() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE conversations(id TEXT, members TEXT);
             CREATE TABLE receipts(message_id TEXT, user_id TEXT, kind TEXT);
             INSERT INTO conversations VALUES('c','[\"a\",\"b\"]');
             INSERT INTO receipts VALUES('m','a','read'),('m','b','delivered'),('m','gone','read');",
        )
        .unwrap();
        let n: i64 = c
            .query_row(
                "SELECT count(DISTINCT r.user_id) FROM receipts r
                 WHERE r.message_id='m' AND r.kind='read'
                 AND EXISTS (SELECT 1 FROM conversations cv, json_each(cv.members) j
                             WHERE cv.id='c' AND j.value=r.user_id)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        // b only has a delivery receipt, gone has left the group.
        assert_eq!(n, 1);
    }
}
