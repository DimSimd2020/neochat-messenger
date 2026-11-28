//! The server stores a password-encrypted key bundle and an encrypted copy of history,
//! so a new device can restore the account with the password. A second envelope wraps
//! the same identity and history key with the high-entropy recovery code.
//!
//! `auth` and the key-bundle wrapping key come from the password (Argon2id, then HKDF).
//! The random history key stays client-encrypted in both envelopes. The server cannot
//! read either envelope, but its password-wrapped copy allows offline password guesses.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rusqlite::params;
use serde_json::{Value, json};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::engine::Inner;
use crate::error::{Error, Result};
use crate::files;
use crate::keys::{b64, random_bytes, sha256};
use crate::store::{kv_del, kv_get, kv_get_str, kv_set, now_ms};

/// History is re-uploaded at most this often, and only after something changed.
const UPLOAD_EVERY_MS: i64 = 10 * 60 * 1000;
const RESTORE_RETRY_MS: i64 = 60_000;
/// Server-side cap for one history backup.
pub const MAX_HISTORY: u64 = 200 << 20;

pub struct PasswordKeys {
    pub auth: String,
    pub backup: Zeroizing<[u8; 32]>,
}

/// Same username and password give the same keys on every device.
pub fn derive(username: &str, password: &str) -> Result<PasswordKeys> {
    let salt = sha256(format!("neochat-password-v1\n{username}").as_bytes());
    let params = Params::new(19 * 1024, 2, 1, Some(32)).map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    let mut master = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &salt[..16], &mut master[..])
        .map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    let hk = Hkdf::<Sha256>::new(None, &master[..]);
    let mut auth = Zeroizing::new([0u8; 32]);
    let mut backup = Zeroizing::new([0u8; 32]);
    hk.expand(b"neochat-auth-v1", &mut auth[..]).map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    hk.expand(b"neochat-backup-v1", &mut backup[..]).map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    Ok(PasswordKeys { auth: b64(&auth[..]), backup })
}

/// Separate keys for the identity blob and the history stream.
pub fn subkey(backup: &[u8], label: &str) -> Result<Zeroizing<[u8; 32]>> {
    let mut out = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, backup)
        .expand(format!("neochat-{label}-v1").as_bytes(), &mut out[..])
        .map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    Ok(out)
}

/// XChaCha20-Poly1305 with a random nonce in front of the ciphertext.
pub fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let nonce = random_bytes::<24>();
    let mut out = nonce.to_vec();
    let ct = XChaCha20Poly1305::new(key.into())
        .encrypt(XNonce::from_slice(&nonce), plaintext)
        .map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn open(key: &[u8; 32], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 24 {
        return Err(Error::Crypto("Неверный пароль или повреждённая копия".into()));
    }
    XChaCha20Poly1305::new(key.into())
        .decrypt(XNonce::from_slice(&data[..24]), &data[24..])
        .map_err(|_| Error::Crypto("Неверный пароль или повреждённая копия".into()))
}

#[cfg(test)]
fn seal_keys(backup: &[u8; 32], account_identity: &[u8]) -> Result<Vec<u8>> {
    seal(&*subkey(backup, "keys")?, json!({"account_identity": b64(account_identity)}).to_string().as_bytes())
}

#[cfg(test)]
fn open_keys(backup: &[u8; 32], blob: &[u8]) -> Result<Vec<u8>> {
    let v: Value = serde_json::from_slice(&open(&*subkey(backup, "keys")?, blob)?)?;
    crate::keys::unb64(v["account_identity"].as_str().unwrap_or_default())
}

pub struct KeyBundle {
    pub account_identity: Vec<u8>,
    pub history_key: Option<Zeroizing<[u8; 32]>>,
}

pub fn seal_key_bundle(backup: &[u8; 32], account_identity: &[u8], history_key: &[u8; 32]) -> Result<Vec<u8>> {
    seal(
        &*subkey(backup, "keys")?,
        json!({"account_identity": b64(account_identity), "history_key": b64(history_key)}).to_string().as_bytes(),
    )
}

/// Older password envelopes contain only the identity; their history key comes from the password.
pub fn open_key_bundle(backup: &[u8; 32], blob: &[u8]) -> Result<KeyBundle> {
    let v: Value = serde_json::from_slice(&open(&*subkey(backup, "keys")?, blob)?)?;
    let account_identity = crate::keys::unb64(v["account_identity"].as_str().unwrap_or_default())?;
    let history_key = v["history_key"]
        .as_str()
        .map(crate::keys::unb64)
        .transpose()?
        .map(|key| {
            let arr: [u8; 32] = key.try_into().map_err(|_| Error::Crypto("Повреждён ключ копии переписки".into()))?;
            Ok::<_, Error>(Zeroizing::new(arr))
        })
        .transpose()?;
    Ok(KeyBundle { account_identity, history_key })
}

pub fn recovery_auth_token(secret: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, secret)
        .expand(b"neochat-recovery-auth-v1", &mut key[..])
        .map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    Ok(key)
}

fn recovery_backup_key(secret: &[u8; 32]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, secret)
        .expand(b"neochat-recovery-backup-v1", &mut key[..])
        .map_err(|_| Error::Crypto("Ошибка шифрования".into()))?;
    Ok(key)
}

pub fn seal_recovery(secret: &[u8; 32], account_identity: &[u8], history_key: &[u8; 32]) -> Result<Vec<u8>> {
    let payload = json!({"account_identity": b64(account_identity), "history_key": b64(history_key)});
    seal(&*recovery_backup_key(secret)?, payload.to_string().as_bytes())
}

pub fn open_recovery(secret: &[u8; 32], blob: &[u8]) -> Result<KeyBundle> {
    let v: Value = serde_json::from_slice(&open(&*recovery_backup_key(secret)?, blob)?)?;
    let account_identity = crate::keys::unb64(v["account_identity"].as_str().unwrap_or_default())?;
    let history_key: [u8; 32] = crate::keys::unb64(v["history_key"].as_str().unwrap_or_default())?
        .try_into()
        .map_err(|_| Error::Crypto("Повреждён ключ копии переписки".into()))?;
    Ok(KeyBundle { account_identity, history_key: Some(Zeroizing::new(history_key)) })
}

impl Inner {
    pub(crate) fn backup_key(&self) -> Result<Option<Zeroizing<[u8; 32]>>> {
        Ok(kv_get(&self.db().conn, "backup_key")?.and_then(|k| <[u8; 32]>::try_from(k).ok()).map(Zeroizing::new))
    }

    /// Runs maybe_upload_history on its own thread so a large upload never delays messages.
    pub fn spawn_history_upload(self: &std::sync::Arc<Self>) {
        struct RunningGuard(std::sync::Arc<Inner>);
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                self.0.history_running.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        if self.history_running.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let guard = RunningGuard(self.clone());
        let me = self.clone();
        let _ = std::thread::Builder::new().name("neocore-history".into()).spawn(move || {
            let _guard = guard;
            let _ = me.maybe_upload_history();
        });
    }

    /// Uploads the history when it changed and the last upload is old enough.
    pub fn maybe_upload_history(&self) -> Result<()> {
        let Some(key) = self.backup_key()? else { return Ok(()) };
        let (pending, next) = {
            let db = self.db();
            (kv_get(&db.conn, "history_restore_pending")?.is_some(),
                kv_get_str(&db.conn, "history_restore_retry_at")?.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0))
        };
        if pending {
            if now_ms() >= next && self.restore_history(&key)? {
                self.history_restored();
            }
            return Ok(());
        }
        let (last_at, last_mark, mark) = {
            let db = self.db();
            let last_at: i64 = kv_get_str(&db.conn, "history_uploaded_at")?.and_then(|v| v.parse().ok()).unwrap_or(0);
            let last_mark = kv_get_str(&db.conn, "history_mark")?.unwrap_or_default();
            let mark: String = db.conn.query_row(
                "SELECT COALESCE(MAX(local_id), 0) || ':' || count(*) || ':' || (SELECT count(*) FROM deleted_messages) || ':' || (SELECT count(*) FROM contacts) || ':' || (SELECT count(*) FROM conversations) FROM messages",
                [],
                |r| r.get(0),
            )?;
            (last_at, last_mark, mark)
        };
        // A new own device asks for an immediate upload (kv "history_force").
        let force = kv_get_str(&self.db().conn, "history_force")?.is_some();
        if !force && (mark == last_mark || now_ms() - last_at < UPLOAD_EVERY_MS) {
            return Ok(());
        }
        if !self.upload_history(&key)? {
            return Ok(());
        }
        let db = self.db();
        crate::store::kv_del(&db.conn, "history_force")?;
        kv_set(&db.conn, "history_uploaded_at", now_ms().to_string().as_bytes())?;
        kv_set(&db.conn, "history_mark", mark.as_bytes())?;
        Ok(())
    }

    pub fn upload_history(&self, key: &[u8; 32]) -> Result<bool> {
        let _history = self.history_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let db = self.db();
            if kv_get(&db.conn, "history_restore_pending")?.is_some() {
                return Ok(false);
            }
            let has_history: bool = db.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE kind IN ('text','file','poll') AND status NOT IN ('queued','sending','failed'))
                 OR EXISTS(SELECT 1 FROM deleted_messages)", [], |r| r.get(0),
            )?;
            if !has_history {
                return Ok(false);
            }
        }
        let tmp = self.data_dir.join("tmp");
        let enc = tmp.join("history.enc");
        let res = (|| {
            let nonce = random_bytes::<19>();
            let hist_key = subkey(key, "history")?;
            let mut out = BufWriter::new(File::create(&enc)?);
            out.write_all(&nonce)?;
            let mut stream = files::StreamEncryptor::new(out, &hist_key, &nonce);
            self.export_history(&mut stream)?;
            stream.finish()?;
            let token = self.access_token()?;
            self.api()?.upload("/v1/accounts/current/history", &token, &enc)
        })();
        let _ = std::fs::remove_file(&enc);
        res.map(|()| true)
    }

    /// Downloads and imports the history backup, if the account has one.
    pub fn restore_history(&self, key: &[u8; 32]) -> Result<bool> {
        let _history = self.history_lock.lock().unwrap_or_else(|e| e.into_inner());
        let pending = {
            let db = self.db();
            let pending = kv_get(&db.conn, "history_restore_pending")?.unwrap_or_else(|| uuid::Uuid::new_v4().as_bytes().to_vec());
            kv_set(&db.conn, "history_restore_pending", &pending)?;
            kv_set(&db.conn, "history_restore_retry_at", (now_ms() + RESTORE_RETRY_MS).to_string().as_bytes())?;
            pending
        };
        let tmp = self.data_dir.join("tmp");
        let down = tmp.join("history.down");
        let res: Result<bool> = (|| {
            let token = self.access_token()?;
            match self.api()?.download("/v1/accounts/current/history", &token, &down, MAX_HISTORY) {
                Err(Error::Api { status: 404, .. }) => return Ok(false),
                r => r?,
            };
            let mut r = BufReader::new(File::open(&down)?);
            let mut nonce = [0u8; 19];
            r.read_exact(&mut nonce).map_err(|_| Error::Crypto("Копия переписки повреждена".into()))?;
            self.import_history(r, key, &nonce)?;
            Ok(true)
        })();
        let _ = std::fs::remove_file(&down);
        let restored = res?;
        {
            let db = self.db();
            if kv_get(&db.conn, "backup_key")?.as_deref() == Some(key.as_slice())
                && kv_get(&db.conn, "history_restore_pending")?.as_deref() == Some(pending.as_slice())
            {
                kv_del(&db.conn, "history_restore_pending")?;
                kv_del(&db.conn, "history_restore_retry_at")?;
            }
        }
        drop(_history);
        if !restored {
            return Ok(false);
        }
        // Imported contacts need their current device lists before anyone can write to them.
        let ids: Vec<String> = {
            let db = self.db();
            let mut st = db.conn.prepare("SELECT user_id FROM contacts")?;
            st.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?
        };
        for id in ids {
            let _ = self.refresh_user(&id);
        }
        Ok(true)
    }

    pub(crate) fn restore_account_history(&self) -> Result<Value> {
        let key = self.backup_key()?.ok_or(Error::NotLoggedIn)?;
        let restored = self.restore_history(&key)?;
        if restored {
            self.history_restored();
        }
        Ok(json!({"restored": restored}))
    }

    fn history_restored(&self) {
        self.emit(json!({"type": "history_restored"}));
        self.emit(json!({"type": "conversations_changed"}));
    }

    /// One JSON object per line, streamed so large histories never sit in memory.
    fn export_history(&self, w: &mut impl Write) -> Result<()> {
        let db = self.db();
        let mut st = db.conn.prepare(
            "SELECT user_id, username, first_name, last_name, account_key, identity_epoch, roster_revision, verified, is_contact, added_at FROM contacts",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let line = json!({"t": "contact", "user_id": r.get::<_, String>(0)?, "username": r.get::<_, String>(1)?, "first_name": r.get::<_, String>(2)?,
                "last_name": r.get::<_, String>(3)?, "account_key": b64(&r.get::<_, Vec<u8>>(4)?), "identity_epoch": r.get::<_, String>(5)?,
                "roster_revision": r.get::<_, i64>(6)?, "verified": r.get::<_, i64>(7)?, "is_contact": r.get::<_, i64>(8)?, "added_at": r.get::<_, i64>(9)?});
            writeln!(w, "{line}")?;
        }
        drop(rows);
        let mut st = db.conn.prepare(
            "SELECT id, kind, title, peer_user_id, owner_id, revision, members, archived, left_group, last_activity, last_preview, description, tags FROM conversations",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let line = json!({"t": "conversation", "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "title": r.get::<_, String>(2)?,
                "peer_user_id": r.get::<_, Option<String>>(3)?, "owner_id": r.get::<_, Option<String>>(4)?, "revision": r.get::<_, String>(5)?,
                "members": r.get::<_, String>(6)?, "archived": r.get::<_, i64>(7)?, "left_group": r.get::<_, i64>(8)?,
                "last_activity": r.get::<_, i64>(9)?, "last_preview": r.get::<_, String>(10)?, "description": r.get::<_, String>(11)?, "tags": r.get::<_, String>(12)?});
            writeln!(w, "{line}")?;
        }
        drop(rows);
        let mut st = db.conn.prepare(
            "SELECT id, conversation_id, sender_user_id, sender_device_id, outgoing, kind, body, reply_to, file, status, server_id, sent_at, poll, fwd, edited_at FROM messages
             WHERE kind IN ('text','file','poll') AND status NOT IN ('queued','sending','failed')
               AND (kind<>'file' OR (COALESCE(json_extract(file,'$.once'),0)<>1 AND json_extract(file,'$.ttl_ms') IS NULL))
             ORDER BY local_id",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let kind = r.get::<_, String>(5)?;
            let file = r.get::<_, Option<String>>(8)?;
            if kind == "file" {
                if let Some(raw) = &file {
                    if serde_json::from_str::<crate::outbox::FileMeta>(raw).is_ok_and(|m| m.is_ephemeral()) {
                        continue;
                    }
                }
            }
            let line = json!({"t": "message", "id": r.get::<_, String>(0)?, "conversation_id": r.get::<_, String>(1)?, "sender_user_id": r.get::<_, String>(2)?,
                "sender_device_id": r.get::<_, String>(3)?, "outgoing": r.get::<_, i64>(4)?, "kind": kind, "body": r.get::<_, String>(6)?,
                "reply_to": r.get::<_, Option<String>>(7)?, "file": file, "status": r.get::<_, String>(9)?,
                "server_id": r.get::<_, Option<String>>(10)?, "sent_at": r.get::<_, i64>(11)?, "poll": r.get::<_, Option<String>>(12)?, "fwd": r.get::<_, Option<String>>(13)?, "edited_at": r.get::<_, i64>(14)?});
            writeln!(w, "{line}")?;
        }
        drop(rows);
        let mut st = db.conn.prepare("SELECT poll_id, user_id, choices, at FROM poll_votes")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let line = json!({"t": "vote", "poll_id": r.get::<_, String>(0)?, "user_id": r.get::<_, String>(1)?, "choices": r.get::<_, String>(2)?, "at": r.get::<_, i64>(3)?});
            writeln!(w, "{line}")?;
        }
        drop(rows);
        let mut st = db.conn.prepare("SELECT message_id, conversation_id, sender_user_id FROM deleted_messages")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let line = json!({"t": "delete", "id": r.get::<_, String>(0)?, "conversation_id": r.get::<_, String>(1)?, "sender_user_id": r.get::<_, String>(2)?});
            writeln!(w, "{line}")?;
        }
        w.flush()?;
        Ok(())
    }

    fn import_history(&self, input: impl Read, key: &[u8; 32], nonce: &[u8; 19]) -> Result<()> {
        let mut db = self.db();
        if kv_get(&db.conn, "backup_key")?.as_deref() != Some(key.as_slice()) {
            return Err(Error::NotLoggedIn);
        }
        let me = kv_get_str(&db.conn, "user_id")?.ok_or(Error::NotLoggedIn)?;
        let tx = db.conn.transaction()?;
        let hist_key = subkey(key, "history")?;
        let mut line_buf = Zeroizing::new(Vec::<u8>::new());
        files::decrypt_chunks(input, &*hist_key, nonce, |chunk| {
            let mut start = 0;
            for (i, &b) in chunk.iter().enumerate() {
                if b == b'\n' {
                    line_buf.extend_from_slice(&chunk[start..i]);
                    if !line_buf.is_empty() {
                        let line = std::str::from_utf8(&line_buf).map_err(|_| Error::Crypto("Копия переписки повреждена".into()))?;
                        import_history_line(&tx, &me, line)?;
                        line_buf.clear();
                    }
                    start = i + 1;
                }
            }
            if start < chunk.len() {
                line_buf.extend_from_slice(&chunk[start..]);
                if line_buf.len() > (4 << 20) {
                    return Err(Error::Crypto("Копия переписки повреждена".into()));
                }
            }
            Ok(())
        })?;
        if !line_buf.is_empty() {
            let line = std::str::from_utf8(&line_buf).map_err(|_| Error::Crypto("Копия переписки повреждена".into()))?;
            import_history_line(&tx, &me, line)?;
            line_buf.clear();
        }
        tx.commit()?;
        Ok(())
    }
}

fn import_history_line(tx: &rusqlite::Transaction, me: &str, line: &str) -> Result<()> {
    let v: Value = serde_json::from_str(line)?;
    let st = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let int = |k: &str| v[k].as_i64().unwrap_or(0);
    match v["t"].as_str().unwrap_or("") {
        "contact" if st("user_id") != me => {
            tx.execute(
                "INSERT OR IGNORE INTO contacts(user_id, username, first_name, last_name, account_key, identity_epoch, roster_revision, verified, is_contact, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![st("user_id"), st("username"), st("first_name"), st("last_name"), crate::keys::unb64(&st("account_key"))?,
                    st("identity_epoch"), int("roster_revision"), int("verified"), int("is_contact"), int("added_at")],
            )?;
        }
        "conversation" => {
            let tags = if st("tags").is_empty() { "{}".to_string() } else { st("tags") };
            tx.execute(
                "INSERT OR IGNORE INTO conversations(id, kind, title, peer_user_id, owner_id, revision, members, archived, left_group, last_activity, last_preview, description, tags)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![st("id"), st("kind"), st("title"), v["peer_user_id"].as_str(), v["owner_id"].as_str(), st("revision"), st("members"),
                    int("archived"), int("left_group"), int("last_activity"), st("last_preview"), st("description"), tags],
            )?;
        }
        "message" => {
            let kind = st("kind");
            let file = match v["file"].as_str() {
                Some(raw) if kind == "file" => {
                    let Ok(meta) = serde_json::from_str::<crate::outbox::FileMeta>(raw) else {
                        return Ok(());
                    };
                    Some(serde_json::to_string(&meta.sanitized())?)
                }
                other => other.map(str::to_string),
            };
            tx.execute(
                "INSERT OR IGNORE INTO messages(id, conversation_id, sender_user_id, sender_device_id, outgoing, kind, body, reply_to, file, status, server_id, sent_at, poll, fwd, edited_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15
                 WHERE NOT EXISTS(SELECT 1 FROM deleted_messages WHERE message_id=?1 AND conversation_id=?2 AND sender_user_id=?3)",
                params![st("id"), st("conversation_id"), st("sender_user_id"), st("sender_device_id"), int("outgoing"), kind, st("body"),
                    v["reply_to"].as_str(), file, st("status"), v["server_id"].as_str(), int("sent_at"), v["poll"].as_str(), v["fwd"].as_str(), int("edited_at")],
            )?;
        }
        "delete" => {
            Inner::apply_delete(tx, &st("conversation_id"), &st("sender_user_id"), &json!({"id": st("id")}))?;
        }
        "vote" => {
            tx.execute(
                "INSERT OR IGNORE INTO poll_votes(poll_id, user_id, choices, at) VALUES (?1, ?2, ?3, ?4)",
                params![st("poll_id"), st("user_id"), st("choices"), int("at")],
            )?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::BufRead;
    use super::*;

    #[test]
    fn failed_restore_keeps_cloud_copy_and_retries_legacy_history() {
        use std::net::TcpListener;

        let dir = std::env::temp_dir().join(format!("neochat-restore-{}", uuid::Uuid::new_v4()));
        let core = crate::engine::Core::open(&json!({"data_dir": dir, "db_key": "ab".repeat(32), "foreground": false}), Box::new(|_| {})).unwrap();
        let key = [42; 32];
        let legacy = dir.join("legacy.jsonl");
        std::fs::write(&legacy, concat!(
            "{\"t\":\"conversation\",\"id\":\"chat\",\"kind\":\"direct\",\"revision\":\"1\",\"members\":\"[]\"}\n",
            "{\"t\":\"message\",\"id\":\"legacy\",\"conversation_id\":\"chat\",\"sender_user_id\":\"peer\",\"kind\":\"text\",\"body\":\"legacy message\",\"status\":\"received\"}\n",
        )).unwrap();
        let nonce = [3; 19];
        let encrypted = dir.join("legacy.enc");
        files::encrypt_with(&legacy, &encrypted, *subkey(&key, "history").unwrap(), nonce).unwrap();
        let mut payload = nonce.to_vec();
        payload.extend(std::fs::read(encrypted).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut history_requests = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() { break; }
                }
                assert!(!request.starts_with("PUT /v1/accounts/current/history"), "an unread backup must never be overwritten");
                let (status, bytes) = if request.starts_with("GET /v1/accounts/current/history ") {
                    history_requests += 1;
                    ("200 OK", if history_requests == 1 { &payload[..payload.len() - 1] } else { &payload[..] })
                } else {
                    ("404 Not Found", &b"{}"[..])
                };
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()).unwrap();
                stream.write_all(bytes).unwrap();
                if history_requests == 2 { break; }
            }
        });
        {
            let db = core.inner.db();
            for (name, value) in [
                ("user_id", "me"), ("device_id", "device"), ("server", &base),
                ("access_token", "fixture"), ("refresh_token", "fixture"),
                ("access_expires_at", &(now_ms() + 600_000).to_string()),
            ] {
                kv_set(&db.conn, name, value.as_bytes()).unwrap();
            }
            kv_set(&db.conn, "backup_key", &key).unwrap();
            kv_set(&db.conn, "history_restore_pending", b"1").unwrap();
            db.conn.execute(
                "INSERT INTO messages(id,conversation_id,sender_user_id,outgoing,kind,body,status,sent_at)
                 VALUES ('local','chat','me',1,'text','local message','sent',1)", [],
            ).unwrap();
        }
        assert!(matches!(core.inner.restore_history(&key), Err(Error::Crypto(_))));
        assert!(!core.inner.upload_history(&key).unwrap());
        core.inner.maybe_upload_history().unwrap();
        {
            let db = core.inner.db();
            assert_eq!(kv_get(&db.conn, "history_restore_pending").unwrap().as_deref(), Some(&b"1"[..]));
            assert_eq!(db.conn.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
            kv_set(&db.conn, "history_restore_retry_at", b"0").unwrap();
        }
        core.inner.maybe_upload_history().unwrap();
        {
            let db = core.inner.db();
            assert!(kv_get(&db.conn, "history_restore_pending").unwrap().is_none());
            assert_eq!(db.conn.query_row("SELECT count(*) FROM messages WHERE id IN ('local','legacy')", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        }
        server.join().unwrap();
        drop(core);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keys_are_stable_and_separate() {
        let a = derive("anna", "correct horse battery").unwrap();
        let b = derive("anna", "correct horse battery").unwrap();
        let c = derive("boris", "correct horse battery").unwrap();
        assert_eq!(a.auth, b.auth);
        assert_eq!(a.backup[..], b.backup[..]);
        assert_ne!(a.auth, c.auth);
        assert_ne!(crate::keys::unb64(&a.auth).unwrap()[..], a.backup[..]);
        let blob = seal_keys(&a.backup, b"identity").unwrap();
        assert_eq!(open_keys(&b.backup, &blob).unwrap(), b"identity");
        assert!(open_keys(&c.backup, &blob).is_err());
    }

    #[test]
    fn recovery_auth_and_backup_keys_are_domain_separated() {
        let secret = [77u8; 32];
        let auth = recovery_auth_token(&secret).unwrap();
        let enc = recovery_backup_key(&secret).unwrap();
        assert_ne!(&auth[..], &enc[..]);
        assert_ne!(&auth[..], &secret[..]);
        assert_ne!(crate::keys::sha256(&*auth), crate::keys::sha256(&secret));

        let blob = seal_recovery(&secret, b"acc-id", &[9u8; 32]).unwrap();
        let opened = open_recovery(&secret, &blob).unwrap();
        assert_eq!(opened.account_identity, b"acc-id");
        assert!(open_recovery(&auth, &blob).is_err());
    }
}
