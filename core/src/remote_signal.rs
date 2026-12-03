//! Device-targeted signaling over the existing authenticated E2EE outbox.
//! It authorizes no input or capture: native WebRTC must verify its negotiated
//! association and call HostConsent after explicit local approval.
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::engine::{Inner, s};
use crate::error::{Error, Result};
use crate::outbox::Payload;

const MAX_AGE_MS: i64 = 30_000;
const MAX_FUTURE_MS: i64 = 5_000;
const MAX_SDP_BYTES: usize = 20 * 1024;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Offer,
    Answer,
    Cancel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signal<'a> {
    op: Op,
    id: &'a str,
    target_device_id: &'a str,
    sdp: Option<&'a str>,
}

fn invalid() -> Error {
    Error::Invalid("Некорректный сигнал NeoRemote".into())
}

pub(crate) fn canonical_uuid(v: &str) -> bool {
    Uuid::parse_str(v).is_ok_and(|id| !id.is_nil() && id.to_string() == v)
}

fn signal(body: Option<&Value>) -> Result<Signal<'_>> {
    let signal = Signal::deserialize(body.ok_or_else(invalid)?).map_err(|_| invalid())?;
    if !canonical_uuid(signal.id)
        || !canonical_uuid(signal.target_device_id)
        || match signal.op {
            Op::Offer | Op::Answer => !signal.sdp.is_some_and(|s| {
                s.starts_with("v=0\r\n") && s.len() <= MAX_SDP_BYTES && !s.contains('\0')
            }),
            Op::Cancel => signal.sdp.is_some(),
        }
    {
        return Err(invalid());
    }
    Ok(signal)
}

pub(crate) fn fresh(ts: i64, now: i64) -> bool {
    ts > now.saturating_sub(MAX_AGE_MS) && ts <= now.saturating_add(MAX_FUTURE_MS)
}

fn allowed(db: &Connection, conv: &str, me: &str, from: &str, to: &str) -> Result<bool> {
    if from == to || !canonical_uuid(from) || !canonical_uuid(to) {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversations
            WHERE id=?1 AND kind='channel' AND saved=1 AND owner_id=?2
            AND archived=0 AND left_group=0
            AND json_array_length(members)=1 AND json_extract(members, '$[0]')=?2)
          AND (SELECT COUNT(*) FROM known_devices WHERE user_id=?2 AND device_id IN (?3,?4))=2",
        params![conv, me, from, to],
        |r| r.get(0),
    )?)
}

pub(crate) fn validate_route(
    db: &Connection,
    payload: &Payload,
    me: &str,
    local: &str,
) -> Result<String> {
    let signal = signal(payload.group.as_ref())?;
    if payload.sender != me
        || payload.sdev != local
        || !allowed(db, &payload.cid, me, local, signal.target_device_id)?
    {
        return Err(invalid());
    }
    Ok(signal.target_device_id.to_string())
}

pub(crate) fn receive(
    db: &Connection,
    payload: &Payload,
    me: &str,
    local: &str,
    now: i64,
) -> Result<Option<Value>> {
    let Ok(signal) = signal(payload.group.as_ref()) else {
        return Ok(None);
    };
    if payload.sender != me
        || signal.target_device_id != local
        || !fresh(payload.ts, now)
        || !allowed(db, &payload.cid, me, &payload.sdev, local)?
    {
        return Ok(None);
    }
    Ok(Some(json!({
        "type": "remote_signal",
        "from_device_id": payload.sdev,
        "conversation_id": payload.cid,
        "signal": payload.group,
    })))
}

impl Inner {
    pub(crate) fn queue_remote_signal(&self, req: &Value) -> Result<Value> {
        let conv = s(req, "conversation_id")?;
        let (me, local) = self.me()?;
        let mut payload = self.new_payload(conv, "neoremote")?;
        payload.group = req.get("signal").cloned();
        validate_route(&self.db().conn, &payload, &me, &local)?;
        self.enqueue(&payload, false, None, "")?;
        self.wake();
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: &str = "11111111-1111-4111-8111-111111111111";
    const TO: &str = "22222222-2222-4222-8222-222222222222";
    const EXTRA: &str = "33333333-3333-4333-8333-333333333333";

    fn account() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE conversations(id TEXT, kind TEXT, saved INT, owner_id TEXT,
               archived INT, left_group INT, members TEXT);
             CREATE TABLE known_devices(user_id TEXT, device_id TEXT, PRIMARY KEY(user_id, device_id));
             INSERT INTO conversations VALUES ('saved', 'channel', 1, 'me', 0, 0, '["me"]');"#,
        )
        .unwrap();
        for d in [FROM, TO, EXTRA] {
            db.execute("INSERT INTO known_devices VALUES ('me',?1)", [d])
                .unwrap();
        }
        db
    }

    fn test_offer() -> Payload {
        Payload {
            kind: "neoremote".into(),
            cid: "saved".into(),
            sender: "me".into(),
            sdev: FROM.into(),
            ts: 100_000,
            group: Some(json!({
                "op": "offer",
                "id": EXTRA,
                "target_device_id": TO,
                "sdp": "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n"
            })),
            ..Payload::default()
        }
    }

    #[test]
    fn only_a_current_known_own_device_on_the_private_route_receives_the_offer() {
        let db = account();
        let offer = test_offer();
        assert_eq!(validate_route(&db, &offer, "me", FROM).unwrap(), TO);
        let got = receive(&db, &offer, "me", TO, 100_000).unwrap().unwrap();
        assert_eq!(got["from_device_id"], FROM);
        assert!(
            receive(&db, &offer, "me", EXTRA, 100_000)
                .unwrap()
                .is_none()
        );
        assert!(
            receive(&db, &offer, "other", TO, 100_000)
                .unwrap()
                .is_none()
        );
        assert!(receive(&db, &offer, "me", TO, 130_000).unwrap().is_none());
        assert!(receive(&db, &offer, "me", TO, 94_999).unwrap().is_none());
        db.execute("DELETE FROM known_devices WHERE device_id=?1", [FROM])
            .unwrap();
        assert!(receive(&db, &offer, "me", TO, 100_000).unwrap().is_none());
    }

    #[test]
    fn rejects_shared_or_non_saved_channels_and_excess_input() {
        let db = account();
        let mut offer = test_offer();
        offer.group.as_mut().unwrap()["sdp"] =
            json!(format!("v=0\r\n{}", "x".repeat(MAX_SDP_BYTES)));
        assert!(validate_route(&db, &offer, "me", FROM).is_err());
        let mut offer = test_offer();
        offer.group.as_mut().unwrap()["op"] = json!("cancel");
        assert!(
            validate_route(&db, &offer, "me", FROM).is_err(),
            "cancel cannot carry SDP"
        );
        offer
            .group
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("sdp");
        assert!(validate_route(&db, &offer, "me", FROM).is_ok());
        db.execute("UPDATE conversations SET members='[\"me\",\"other\"]'", [])
            .unwrap();
        assert!(validate_route(&db, &offer, "me", FROM).is_err());
        assert!(receive(&db, &offer, "me", TO, 100_000).unwrap().is_none());
        db.execute("UPDATE conversations SET members='[\"me\"]', saved=0", [])
            .unwrap();
        assert!(validate_route(&db, &offer, "me", FROM).is_err());
    }
}
