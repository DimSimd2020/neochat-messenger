//! One foreground file exchange, bound to a verified direct-chat device.
//! The existing Signal outbox encrypts both SDP and file key to the target.
//! File bytes travel only over the data channel after explicit acceptance.
use std::fs::File;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::engine::{Inner, s};
use crate::error::{Error, Result};
use crate::outbox::Payload;
use crate::p2p_files::{self, FileOffer, StagedFile};

const MAX_AGE_MS: i64 = 30_000;
const MAX_FUTURE_MS: i64 = 5_000;

fn canonical_uuid(v: &str) -> bool {
    Uuid::parse_str(v).is_ok_and(|id| !id.is_nil() && id.to_string() == v)
}

pub(crate) fn fresh(ts: i64, now: i64) -> bool {
    ts > now.saturating_sub(MAX_AGE_MS) && ts <= now.saturating_add(MAX_FUTURE_MS)
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Offer,
    Answer,
    Cancel,
    Verified,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire<'a> {
    op: Op,
    id: &'a str,
    target_device_id: &'a str,
    sdp: Option<&'a str>,
    file: Option<Meta<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta<'a> {
    name: &'a str,
    size: u64,
    hash: &'a str,
    key: &'a str,
    nonce: &'a str,
}

fn invalid() -> Error {
    Error::Invalid("Некорректная или завершённая P2P-передача".into())
}
fn decode<const N: usize>(v: &str) -> Result<[u8; N]> {
    if v.len() != 2 * N {
        return Err(invalid());
    }
    let mut out = [0; N];
    hex::decode_to_slice(v, &mut out).map_err(|_| invalid())?;
    Ok(out)
}

fn wire(body: Option<&Value>) -> Result<Wire<'_>> {
    let v = Wire::deserialize(body.ok_or_else(invalid)?).map_err(|_| invalid())?;
    let has_sdp = v
        .sdp
        .is_some_and(|s| s.starts_with("v=0\r\n") && s.len() <= 20 * 1024 && !s.contains('\0'));
    if !canonical_uuid(v.id)
        || !canonical_uuid(v.target_device_id)
        || match v.op {
            Op::Offer => !has_sdp || v.file.is_none(),
            Op::Answer => !has_sdp || v.file.is_some(),
            Op::Cancel | Op::Verified => v.sdp.is_some() || v.file.is_some(),
        }
    {
        return Err(invalid());
    }
    Ok(v)
}

fn peer(db: &Connection, conv: &str, me: &str) -> Result<String> {
    let peer = db
        .query_row(
            "SELECT peer_user_id FROM conversations WHERE id=?1 AND kind='direct'
         AND archived=0 AND left_group=0 AND json_array_length(members)=2
         AND EXISTS(SELECT 1 FROM json_each(members) WHERE value=?2)
         AND EXISTS(SELECT 1 FROM json_each(members) WHERE value=peer_user_id)
         AND peer_user_id<>?2",
            params![conv, me],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(invalid)?;
    Ok(peer)
}

fn known(db: &Connection, user: &str, dev: &str) -> Result<bool> {
    if !canonical_uuid(dev) {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM known_devices WHERE user_id=?1 AND device_id=?2)",
        params![user, dev],
        |r| r.get(0),
    )?)
}

pub(crate) fn validate_route(
    db: &Connection,
    payload: &Payload,
    me: &str,
    dev: &str,
) -> Result<(String, String)> {
    let remote = peer(db, &payload.cid, me)?;
    let v = wire(payload.group.as_ref())?;
    if payload.sender != me
        || payload.sdev != dev
        || dev == v.target_device_id
        || !known(db, me, dev)?
        || !known(db, &remote, v.target_device_id)?
    {
        return Err(invalid());
    }
    Ok((remote, v.target_device_id.to_string()))
}

pub(crate) struct Incoming {
    op: Op,
    id: String,
    conv: String,
    account: String,
    peer: String,
    device: String,
    offer: Option<(String, FileOffer)>,
    sdp: Option<String>,
}

pub(crate) fn receive(
    db: &Connection,
    p: &Payload,
    me: &str,
    local: &str,
    now: i64,
) -> Result<Option<Incoming>> {
    let Ok(v) = wire(p.group.as_ref()) else {
        return Ok(None);
    };
    if v.target_device_id != local
        || !fresh(p.ts, now)
        || p.sender == me
        || peer(db, &p.cid, me).ok().as_deref() != Some(p.sender.as_str())
        || !known(db, &p.sender, &p.sdev)?
        || !known(db, me, local)?
    {
        return Ok(None);
    }
    let offer = v.file.and_then(|m| -> Option<_> {
        let offer = FileOffer::from_e2ee(
            Uuid::parse_str(v.id).ok()?,
            m.size,
            decode(m.hash).ok()?,
            Zeroizing::new(decode(m.key).ok()?),
            decode(m.nonce).ok()?,
        )
        .ok()?;
        Some((crate::files::safe_name(m.name), offer))
    });
    if v.op == Op::Offer && offer.is_none() {
        return Ok(None);
    }
    Ok(Some(Incoming {
        op: v.op,
        id: v.id.into(),
        conv: p.cid.clone(),
        account: me.into(),
        peer: p.sender.clone(),
        device: p.sdev.clone(),
        offer,
        sdp: v.sdp.map(str::to_string),
    }))
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Prepared,
    Offered,
    Pending,
    Accepted,
    Receiving,
    Sending,
    Complete,
    Cancelled,
}

pub(crate) struct Transfer {
    id: String,
    account: String,
    conv: String,
    peer: String,
    device: String,
    name: String,
    offer: Option<FileOffer>,
    staged: Option<StagedFile>,
    phase: Phase,
    expires: Instant,
}

impl Inner {
    fn p2p_slot(&self) -> MutexGuard<'_, Option<Transfer>> {
        let mut slot = self.p2p.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|t| t.expires <= Instant::now()) {
            slot.take();
        }
        slot
    }

    pub(crate) fn sweep_p2p(&self) {
        let mut slot = self.p2p_slot();
        let revoked = slot
            .as_ref()
            .filter(|t| t.phase != Phase::Cancelled && t.phase != Phase::Complete)
            .is_some_and(|t| {
                self.me().ok().is_none_or(|(me, local)| {
                    let db = self.db();
                    me != t.account
                        || !known(&db.conn, &me, &local).unwrap_or(false)
                        || !known(&db.conn, &t.peer, &t.device).unwrap_or(false)
                })
            });
        if revoked {
            let t = slot.as_mut().expect("revoked slot exists");
            t.phase = Phase::Cancelled;
            t.expires = Instant::now() + Duration::from_secs(10);
            let id = t.id.clone();
            drop(slot);
            self.emit(json!({"type":"p2p_signal","op":"cancel","id":id}));
        }
    }

    pub(crate) fn p2p_devices(&self, p: &Value) -> Result<Value> {
        let c = s(p, "conversation_id")?;
        self.fetch_conversation(c)?;
        self.check_can_send(c)?;
        let (me, _) = self.me()?;
        let db = self.db();
        let other = peer(&db.conn, c, &me)?;
        let mut q = db
            .conn
            .prepare("SELECT device_id FROM known_devices WHERE user_id=?1 ORDER BY device_id")?;
        let ids = q.query_map([other], |r| r.get::<_, String>(0))?;
        Ok(Value::Array(
            ids.collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .map(|id| json!({"device_id": id}))
                .collect(),
        ))
    }

    pub(crate) fn p2p_prepare(&self, p: &Value) -> Result<Value> {
        if self.p2p_slot().is_some() {
            return Err(invalid());
        }
        let conv = s(p, "conversation_id")?;
        let device = s(p, "device_id")?;
        let name = crate::files::safe_name(s(p, "name")?);
        self.check_can_send(conv)?;
        let (me, _) = self.me()?;
        let other = {
            let db = self.db();
            let other = peer(&db.conn, conv, &me)?;
            if !known(&db.conn, &other, device)? {
                return Err(invalid());
            }
            other
        };
        let ice = self.ice_servers()?;
        let file = File::open(s(p, "path")?)?;
        let stat = file.metadata()?;
        if !stat.is_file() {
            return Err(invalid());
        }
        let size = stat.len();
        let (offer, staged) = p2p_files::prepare_staged(&self.data_dir.join("tmp"), file, size)?;
        let id = offer.id().to_string();
        let bytes = offer.ciphertext_size();
        let mut slot = self.p2p_slot();
        if slot.is_some() || self.me()?.0 != me {
            return Err(invalid());
        }
        *slot = Some(Transfer {
            id: id.clone(),
            account: me,
            conv: conv.into(),
            peer: other,
            device: device.into(),
            name,
            offer: Some(offer),
            staged: Some(staged),
            phase: Phase::Prepared,
            expires: Instant::now() + Duration::from_secs(60),
        });
        Ok(json!({"id": id, "size": size, "ciphertext_size": bytes, "ice_servers": ice}))
    }

    fn send_p2p(
        &self,
        t: &Transfer,
        op: &str,
        sdp: Option<&str>,
        meta: Option<Value>,
    ) -> Result<()> {
        self.check_can_send(&t.conv)?;
        let mut p = self.new_payload(&t.conv, "p2p_file")?;
        if p.sender != t.account {
            return Err(invalid());
        }
        let mut body = json!({"op": op, "id": t.id, "target_device_id": t.device});
        if let Some(sdp) = sdp {
            body["sdp"] = json!(sdp);
        }
        if let Some(meta) = meta {
            body["file"] = meta;
        }
        p.group = Some(body);
        let (peer, _) = validate_route(&self.db().conn, &p, &t.account, &p.sdev)?;
        if peer != t.peer {
            return Err(invalid());
        }
        self.enqueue(&p, false, None, "")?;
        self.wake();
        Ok(())
    }

    pub(crate) fn p2p_send_sdp(&self, p: &Value, answer: bool) -> Result<Value> {
        let id = s(p, "id")?;
        let sdp = s(p, "sdp")?;
        let mut slot = self.p2p_slot();
        let t = slot
            .as_mut()
            .filter(|t| {
                t.id == id
                    && t.phase
                        == if answer {
                            Phase::Accepted
                        } else {
                            Phase::Prepared
                        }
            })
            .ok_or_else(invalid)?;
        let meta = if answer {
            None
        } else {
            let offer = t.offer.as_ref().ok_or_else(invalid)?;
            let (key, nonce) = offer.e2ee_material();
            Some(
                json!({"name": t.name, "size": offer.plaintext_size(), "hash": hex::encode(offer.ciphertext_digest()),
                        "key": hex::encode(key), "nonce": hex::encode(nonce)}),
            )
        };
        self.send_p2p(t, if answer { "answer" } else { "offer" }, Some(sdp), meta)?;
        t.phase = if answer {
            Phase::Receiving
        } else {
            Phase::Offered
        };
        t.expires = Instant::now() + Duration::from_secs(if answer { 1800 } else { 60 });
        Ok(Value::Null)
    }

    pub(crate) fn p2p_accept(&self, p: &Value) -> Result<Value> {
        let id = s(p, "id")?;
        let ice = self.ice_servers()?;
        let (me, _) = self.me()?;
        let mut slot = self.p2p_slot();
        let t = slot
            .as_mut()
            .filter(|t| t.id == id && t.phase == Phase::Pending && t.account == me)
            .ok_or_else(invalid)?;
        if !known(&self.db().conn, &t.peer, &t.device)? {
            return Err(invalid());
        }
        let staging = StagedFile::new(&self.data_dir.join("tmp"))?;
        let bytes = t.offer.as_ref().ok_or_else(invalid)?.ciphertext_size();
        let res = json!({"ciphertext_path": staging.path(), "ciphertext_size": bytes, "ice_servers": ice});
        t.staged = Some(staging);
        t.phase = Phase::Accepted;
        Ok(res)
    }

    pub(crate) fn p2p_finish(&self, p: &Value) -> Result<Value> {
        let id = s(p, "id")?;
        let (me, _) = self.me()?;
        let mut lock = self.p2p_slot();
        let t = lock
            .as_mut()
            .filter(|t| t.id == id && t.phase == Phase::Receiving && t.account == me)
            .ok_or_else(invalid)?;
        if !known(&self.db().conn, &t.peer, &t.device)? {
            return Err(invalid());
        }
        let name = t.name.clone();
        let offer = t.offer.take().ok_or_else(invalid)?;
        let staging = t.staged.take().ok_or_else(invalid)?;
        drop(lock);
        let output = p2p_files::finish_staged(&self.data_dir.join("tmp"), offer, staging)?;
        let mut lock = self.p2p_slot();
        let t = lock
            .as_mut()
            .filter(|t| t.id == id && t.phase == Phase::Receiving && t.account == me)
            .ok_or_else(invalid)?;
        if self.me()?.0 != me || !known(&self.db().conn, &t.peer, &t.device)? {
            return Err(invalid());
        }
        self.send_p2p(t, "verified", None, None)?;
        let res = json!({"path": output.path(), "name": name});
        t.staged = Some(output);
        t.phase = Phase::Complete;
        Ok(res)
    }

    pub(crate) fn p2p_close(&self, p: &Value, cancel: bool) -> Result<Value> {
        let id = s(p, "id")?;
        let mut slot = self.p2p_slot();
        if !slot.as_ref().is_some_and(|t| t.id == id) {
            return Ok(Value::Null);
        }
        let t = slot.take().expect("transfer ID checked");
        if cancel {
            let _ = self.send_p2p(&t, "cancel", None, None);
        }
        Ok(Value::Null)
    }

    pub(crate) fn apply_p2p_signal(&self, signal: Incoming) {
        let mut slot = self.p2p_slot();
        let event = match signal.op {
            Op::Offer => {
                if slot.is_some() {
                    return;
                }
                let Some((name, offer)) = signal.offer else {
                    return;
                };
                let size = offer.plaintext_size();
                let bytes = offer.ciphertext_size();
                let event = json!({"type":"p2p_signal","op":"offer","id":signal.id,
                    "conversation_id":signal.conv,"device_id":signal.device,"name":name,
                    "size":size,"ciphertext_size":bytes,"sdp":signal.sdp});
                *slot = Some(Transfer {
                    id: signal.id,
                    account: signal.account,
                    conv: signal.conv,
                    peer: signal.peer,
                    device: signal.device,
                    name,
                    offer: Some(offer),
                    staged: None,
                    phase: Phase::Pending,
                    expires: Instant::now() + Duration::from_secs(45),
                });
                event
            }
            _ => {
                let Some(t) = slot.as_mut().filter(|t| {
                    t.id == signal.id
                        && t.account == signal.account
                        && t.conv == signal.conv
                        && t.peer == signal.peer
                        && t.device == signal.device
                }) else {
                    return;
                };
                match signal.op {
                    Op::Answer if t.phase == Phase::Offered => {
                        let (Some(file), Some(offer)) = (&t.staged, &t.offer) else {
                            return;
                        };
                        t.phase = Phase::Sending;
                        t.expires = Instant::now() + Duration::from_secs(1800);
                        json!({"type":"p2p_signal","op":"answer","id":signal.id,"sdp":signal.sdp,
                               "ciphertext_path":file.path(),"ciphertext_size":offer.ciphertext_size()})
                    }
                    Op::Cancel if !matches!(t.phase, Phase::Complete | Phase::Cancelled) => {
                        // Let the client's worker close its stream before releasing the file.
                        t.phase = Phase::Cancelled;
                        t.expires = Instant::now() + Duration::from_secs(10);
                        json!({"type":"p2p_signal","op":"cancel","id":signal.id})
                    }
                    Op::Verified if t.phase == Phase::Sending => {
                        t.phase = Phase::Complete;
                        json!({"type":"p2p_signal","op":"verified","id":signal.id})
                    }
                    _ => return,
                }
            }
        };
        drop(slot);
        self.emit(event);
    }
}
