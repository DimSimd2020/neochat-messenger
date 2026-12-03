//! End-to-end tests against a running NeoChat server.
//!
//! Registration needs a confirmed mailbox, so run it through the Go test server, which confirms
//! addresses at example.test: `NEOCHAT_TEST_DATABASE_URL` (a disposable database, it is wiped) and
//! `NEOCHAT_NATIVE_TEST_COMMAND='["<path to this test binary>", "<test name>"]' go test ./internal/app -run TestNativeEmailFlow`
//! in `server`; the server address reaches the tests as NEOCHAT_E2E_SERVER.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use neocore::Core;
use serde_json::{Value, json};

struct Env {
    server: String,
}

static ENV: std::sync::OnceLock<Option<Arc<Env>>> = std::sync::OnceLock::new();

/// Shared by all tests.
fn env() -> Option<Arc<Env>> {
    ENV.get_or_init(|| {
        let server = std::env::var("NEOCHAT_E2E_SERVER").ok()?;
        Some(Arc::new(Env { server }))
    })
    .clone()
}

struct Client {
    core: Option<Core>,
    dir: PathBuf,
    key: String,
    events: Arc<Mutex<Vec<Value>>>,
}

impl Client {
    fn new() -> Client {
        let dir = std::env::temp_dir().join(format!("neocore-e2e-{}", uuid::Uuid::new_v4()));
        let mut c = Client { core: None, dir, key: hex::encode(rand::random::<[u8; 32]>()), events: Default::default() };
        c.open();
        c
    }

    fn open(&mut self) {
        let ev = self.events.clone();
        let core = Core::open(
            &json!({"data_dir": self.dir.to_string_lossy(), "db_key": self.key, "foreground": std::env::var("NEOCHAT_E2E_LIVE").is_ok()}),
            Box::new(move |s| ev.lock().unwrap().push(serde_json::from_str(s).unwrap())),
        )
        .expect("open core");
        self.core = Some(core);
    }

    fn reopen(&mut self) {
        self.core = None;
        self.open();
    }

    fn call(&self, m: &str, p: Value) -> Value {
        self.core.as_ref().unwrap().call(m, &p).unwrap_or_else(|e| panic!("{m}: {e}"))
    }

    fn try_call(&self, m: &str, p: Value) -> neocore::Result<Value> {
        self.core.as_ref().unwrap().call(m, &p)
    }

    fn sync(&self) {
        self.call("sync_now", json!({}));
    }

    fn messages(&self, conv: &str) -> Vec<Value> {
        self.call("list_messages", json!({"conversation_id": conv, "limit": 200})).as_array().unwrap().clone()
    }

    fn texts(&self, conv: &str) -> Vec<String> {
        self.messages(conv).iter().filter_map(|m| m["text"].as_str().map(str::to_string)).collect()
    }
}

fn register(e: &Env, name: &str) -> (Client, String) {
    register_named(e, name, "Тест")
}

/// The same flow with the display name a test needs. Registration always goes through the test
/// mailbox: the server refuses an account without a confirmed address.
fn register_named(e: &Env, name: &str, display: &str) -> (Client, String) {
    let c = Client::new();
    // Registration needs a confirmed mailbox; the test server confirms addresses at example.test by itself.
    let mail = c.call("registration_email_start", json!({"server": e.server, "email": format!("{name}@example.test")}));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while c.call("registration_email_status", json!({"server": e.server, "ticket": mail["ticket"]}))["verified"] != true {
        assert!(std::time::Instant::now() < deadline, "the test mailbox did not confirm {name}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let res = c.call(
        "register",
        json!({"server": e.server, "username": name, "display_name": display, "password": "correct horse battery", "device_name": "test", "platform": "windows", "email_ticket": mail["ticket"]}),
    );
    assert!(res["recovery_code"].as_str().unwrap().len() > 40);
    (c, res["recovery_code"].as_str().unwrap().to_string())
}

fn uname(prefix: &str) -> String {
    format!("{prefix}_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

fn assert_clean_jpeg(path: &str) {
    let bytes = std::fs::read(path).unwrap();
    assert!(!bytes.is_empty());
    assert!(bytes.starts_with(&[0xFF, 0xD8]));
    assert!(bytes.ends_with(&[0xFF, 0xD9]));
    assert!(!bytes.windows(2).any(|w| w == [0xFF, 0xE1]));
}

fn uid(c: &Client) -> String {
    c.call("status", json!({}))["user_id"].as_str().unwrap().to_string()
}

#[test]
fn profiles_mentions_and_username_067() {
    let Some(e) = env() else { return };
    let an = uname("profile_owner");
    let bn = uname("profile_peer");
    let (alice, _) = register(&e, &an);
    let (bob, _) = register(&e, &bn);
    let b = alice.call("resolve_contact", json!({"username":format!("@{bn}")}));
    let a = bob.call("resolve_contact", json!({"username":an}));
    let cid = alice.call("open_direct",json!({"user_id":b["user_id"]}))["id"].as_str().unwrap().to_string();
    let message = alice.call("send_text",json!({"conversation_id":cid,"text":format!("Пинг @{bn}")}));
    alice.sync(); bob.sync();
    assert_eq!(bob.call("get_conversation",json!({"conversation_id":cid}))["mention_count"],1);
    assert_eq!(bob.messages(&cid).last().unwrap()["unread_mention"],true);
    bob.call("send_text",json!({"conversation_id":cid,"text":"Ответ","reply_to":message["id"]}));
    assert_eq!(bob.call("get_conversation",json!({"conversation_id":cid}))["mention_count"],0);
    assert_eq!(bob.messages(&cid).iter().find(|m|m["id"]==message["id"]).unwrap()["unread_mention"],false);
    alice.call("set_profile_note",json!({"user_id":b["user_id"],"note":"Личная заметка"}));
    assert_eq!(alice.call("user_profile",json!({"user_id":b["user_id"]}))["note"],"Личная заметка");
    assert_eq!(bob.call("user_profile",json!({"user_id":a["user_id"]}))["note"],"");
    assert!(alice.try_call("set_profile_note",json!({"user_id":b["user_id"],"note":"я".repeat(101)})).is_err());
    let group=alice.call("create_group",json!({"title":"Общая группа","member_ids":[b["user_id"]]}));
    let gid=group["id"].as_str().unwrap(); alice.sync();bob.sync();
    assert_eq!(alice.call("user_profile",json!({"user_id":b["user_id"]}))["groups"].as_array().unwrap().len(),1);
    alice.call("send_text",json!({"conversation_id":gid,"text":"@everyone"}));alice.sync();bob.sync();
    assert_eq!(bob.call("get_conversation",json!({"conversation_id":gid}))["mention_count"],1);
    alice.call("mark_read",json!({"conversation_id":gid}));
    bob.call("send_text",json!({"conversation_id":gid,"text":"@everyone @here"}));bob.sync();alice.sync();
    assert_eq!(alice.call("get_conversation",json!({"conversation_id":gid}))["mention_count"],0);
    let renamed=uname("new_handle");
    alice.call("set_profile",json!({"username":renamed}));alice.sync();
    let second=Client::new();
    second.call("login",json!({"server":e.server,"username":renamed,"password":"correct horse battery","device_name":"new phone","platform":"ios"}));
    alice.sync();second.sync();
    assert_eq!(uid(&alice),uid(&second));
    assert_eq!(second.call("user_profile",json!({"user_id":b["user_id"]}))["note"],"Личная заметка");
    let avatar=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/avatar.jpg");
    alice.call("set_profile_photo",json!({"path":avatar}));
    alice.call("set_profile_photo",json!({"path":avatar}));
    let photos=alice.call("profile_photos",json!({}));
    assert_eq!(photos.as_array().unwrap().len(),2);
    let photo=alice.call("profile_photo",json!({"user_id":uid(&alice),"photo_id":photos[0]["id"]}));
    assert_clean_jpeg(photo["path"].as_str().unwrap());
    alice.call("delete_profile_photo",json!({"photo_id":photos[0]["id"]}));
    assert_eq!(alice.call("profile_photos",json!({})).as_array().unwrap().len(),1);
}

#[test]
fn direct_chat_restart_receipts_and_dedupe() {
    let Some(e) = env() else { return };
    let (mut alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);

    let contact = alice.call("resolve_contact", json!({"username": bname, "first_name": "Боб"}));
    assert_eq!(contact["display_name"], "Боб");
    let conv = alice.call("open_direct", json!({"user_id": contact["user_id"]}));
    let cid = conv["id"].as_str().unwrap().to_string();

    alice.call("send_text", json!({"conversation_id": cid, "text": "Привет, Боб!"}));
    alice.sync();
    let sent = alice.messages(&cid);
    assert_eq!(sent.last().unwrap()["status"], "sent", "{sent:?}");

    bob.sync();
    assert_eq!(bob.texts(&cid), vec!["Привет, Боб!"]);
    let bconv = bob.call("get_conversation", json!({"conversation_id": cid}));
    assert_eq!(bconv["unread"], 1);

    // Bob's delivered receipt and reply reach Alice.
    bob.call("send_text", json!({"conversation_id": cid, "text": "Привет!"}));
    bob.sync();
    alice.sync();
    let a = alice.messages(&cid);
    assert_eq!(a.iter().map(|m| m["text"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Привет, Боб!", "Привет!"]);
    assert_eq!(a[0]["status"], "delivered", "{a:?}");

    // Read receipt.
    bob.call("mark_read", json!({"conversation_id": cid}));
    bob.sync();
    alice.sync();
    assert_eq!(alice.messages(&cid)[0]["status"], "read");

    // Sessions and keys survive a restart.
    alice.reopen();
    alice.call("send_text", json!({"conversation_id": cid, "text": "после перезапуска"}));
    alice.sync();
    bob.sync();
    assert_eq!(bob.texts(&cid).last().unwrap(), "после перезапуска");

    // Replaying the whole feed must not duplicate messages.
    bob.core.as_ref().unwrap().inner.db().conn.execute("DELETE FROM kv WHERE k='cursor'", []).unwrap();
    bob.sync();
    assert_eq!(bob.texts(&cid).len(), 3);
}

#[test]
fn reply_renews_expired_session_for_another_own_device() {
    use futures::executor::block_on;
    use libsignal_protocol::{
        DeviceId, GenericSignedPreKey, IdentityKeyPair, InMemSignalProtocolStore, KyberPreKeyRecord, PreKeyBundle,
        ProtocolAddress, SessionStore, SessionUsabilityRequirements, SignedPreKeyRecord, process_prekey_bundle,
    };
    use std::time::SystemTime;

    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let phone = Client::new();
    phone.call("login", json!({"server": e.server, "username": bname, "password": "correct horse battery", "device_name": "phone", "platform": "android"}));
    phone.sync();
    bob.sync();

    let bob_core = &bob.core.as_ref().unwrap().inner;
    let phone_core = &phone.core.as_ref().unwrap().inner;
    let (_, bob_device) = bob_core.me().unwrap();
    let (bob_user, phone_device) = phone_core.me().unwrap();
    // Seed a real Signal session with an expired timestamp, as if the second
    // device had never acknowledged a message. Keep Alice's session independent.
    let bundle = {
        let db = phone_core.db();
        let read = |sql| db.conn.query_row::<Vec<u8>, _, _>(sql, [], |r| r.get(0)).unwrap();
        let identity = IdentityKeyPair::try_from(read("SELECT v FROM kv WHERE k='device_identity'").as_slice()).unwrap();
        let spk = SignedPreKeyRecord::deserialize(&read("SELECT record FROM signed_prekeys ORDER BY id DESC LIMIT 1")).unwrap();
        let kpk = KyberPreKeyRecord::deserialize(&read("SELECT record FROM kyber_prekeys WHERE last_resort=1")).unwrap();
        let reg = std::str::from_utf8(&read("SELECT v FROM kv WHERE k='registration_id'")).unwrap().parse().unwrap();
        PreKeyBundle::new(reg, DeviceId::new(1).unwrap(), None, spk.id().unwrap(), spk.public_key().unwrap(), spk.signature().unwrap(),
            kpk.id().unwrap(), kpk.public_key().unwrap(), kpk.signature().unwrap(), *identity.identity_key()).unwrap()
    };
    {
        let db = bob_core.db();
        let identity: Vec<u8> = db.conn.query_row("SELECT v FROM kv WHERE k='device_identity'", [], |r| r.get(0)).unwrap();
        let reg: Vec<u8> = db.conn.query_row("SELECT v FROM kv WHERE k='registration_id'", [], |r| r.get(0)).unwrap();
        let mut store = InMemSignalProtocolStore::new(IdentityKeyPair::try_from(identity.as_slice()).unwrap(), std::str::from_utf8(&reg).unwrap().parse().unwrap()).unwrap();
        let local = ProtocolAddress::new(bob_device, DeviceId::new(1).unwrap());
        let remote = ProtocolAddress::new(phone_device.clone(), DeviceId::new(1).unwrap());
        block_on(process_prekey_bundle(&remote, &local, &mut store.session_store, &mut store.identity_store, &bundle, SystemTime::UNIX_EPOCH, &mut rand::rng())).unwrap();
        let session = block_on(store.load_session(&remote)).unwrap().unwrap();
        assert!(!session.has_usable_sender_chain(SystemTime::now(), SessionUsabilityRequirements::NotStale).unwrap());
        db.conn.execute("INSERT INTO sessions(address, record) VALUES (?1, ?2)", rusqlite::params![phone_device, session.serialize().unwrap()]).unwrap();
    }

    alice.call("resolve_contact", json!({"username": bname}));
    let chat = alice.call("open_direct", json!({"user_id": bob_user}));
    let cid = chat["id"].as_str().unwrap();
    alice.call("send_text", json!({"conversation_id": cid, "text": "входящее"}));
    alice.sync();
    bob.sync();
    assert_eq!(bob.texts(cid), vec!["входящее"]);

    bob.call("send_text", json!({"conversation_id": cid, "text": "ответ"}));
    bob.sync();
    let reply = bob.messages(cid).pop().unwrap();
    assert_eq!(reply["status"], "sent", "send error: {}", reply["error"]);
    alice.sync();
    phone.sync();
    assert_eq!(alice.texts(cid), vec!["входящее", "ответ"]);
    assert_eq!(phone.texts(cid), vec!["входящее", "ответ"]);
}

/// A message from a device the receiver cannot vouch for becomes a placeholder, but its ciphertext is
/// kept: once the device is trusted, decryption by hand, on schedule or from the server's feed brings it back.
#[test]
fn undecryptable_messages_are_retried() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let bname = uname("bob");
    let (alice, _) = register(&e, &aname);
    let (bob, _) = register(&e, &bname);
    let aid = uid(&alice);
    // Bob learns Alice's device from her profile; Alice opens the chat.
    bob.call("resolve_contact", json!({"username": aname}));
    let contact = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": contact["user_id"]}))["id"].as_str().unwrap().to_string();
    let identity = |c: &Client| -> Vec<u8> {
        c.core.as_ref().unwrap().inner.db().conn.query_row("SELECT identity_key FROM known_devices WHERE user_id=?1", [&aid], |r| r.get(0)).unwrap()
    };
    let set_identity = |c: &Client, key: &[u8]| {
        c.core.as_ref().unwrap().inner.db().conn.execute("UPDATE known_devices SET identity_key=?2 WHERE user_id=?1", rusqlite::params![aid, key]).unwrap();
    };
    let count = |c: &Client, table: &str| -> i64 {
        c.core.as_ref().unwrap().inner.db().conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    };
    let placeholders = |c: &Client| -> Vec<Value> { c.messages(&cid).into_iter().filter(|m| m["kind"] == "undecryptable").collect() };

    let real = identity(&bob);
    let wrong = vec![5u8; real.len()];

    // By hand: two messages arrive while Alice's device is not trusted.
    set_identity(&bob, &wrong);
    alice.call("send_text", json!({"conversation_id": cid, "text": "one"}));
    alice.call("send_text", json!({"conversation_id": cid, "text": "two"}));
    alice.sync();
    bob.sync();
    assert_eq!(placeholders(&bob).len(), 2, "{:?}", bob.messages(&cid));
    assert_eq!(count(&bob, "undecrypted"), 2);
    let first = placeholders(&bob)[0]["id"].as_str().unwrap().to_string();
    let again = bob.call("retry_decrypt", json!({"message_id": first}));
    assert_eq!(again["decrypted"], false, "still untrusted");
    assert!(again["message"].as_str().unwrap().starts_with("Пока не получилось: "), "the reason is reported: {again}");
    assert_eq!(placeholders(&bob).len(), 2);
    set_identity(&bob, &real);
    assert_eq!(bob.call("retry_decrypt", json!({"message_id": first}))["decrypted"], true);
    assert_eq!(bob.texts(&cid), vec!["one", "two"], "{:?}", bob.messages(&cid));
    assert!(placeholders(&bob).is_empty());
    assert_eq!(count(&bob, "undecrypted"), 0);

    // On schedule: the retry is not due yet, then it is.
    set_identity(&bob, &wrong);
    alice.call("send_text", json!({"conversation_id": cid, "text": "three"}));
    alice.sync();
    bob.sync();
    assert_eq!(placeholders(&bob).len(), 1);
    set_identity(&bob, &real);
    bob.sync();
    assert_eq!(placeholders(&bob).len(), 1, "the 20 minutes have not passed");
    bob.core.as_ref().unwrap().inner.db().conn.execute("UPDATE undecrypted SET next_at=0", []).unwrap();
    bob.sync();
    assert!(placeholders(&bob).is_empty(), "{:?}", bob.messages(&cid));
    assert_eq!(bob.texts(&cid).last().unwrap(), "three");

    // A placeholder from before the queue existed has no ciphertext: the feed supplies it again.
    set_identity(&bob, &wrong);
    alice.call("send_text", json!({"conversation_id": cid, "text": "four"}));
    alice.sync();
    bob.sync();
    assert_eq!(placeholders(&bob).len(), 1);
    {
        let db = bob.core.as_ref().unwrap().inner.db();
        db.conn.execute("DELETE FROM undecrypted", []).unwrap();
        db.conn.execute("DELETE FROM kv WHERE k='undecrypted_backfill'", []).unwrap();
    }
    set_identity(&bob, &real);
    let old = placeholders(&bob)[0]["id"].as_str().unwrap().to_string();
    assert_eq!(bob.call("retry_decrypt", json!({"message_id": old}))["decrypted"], true);
    assert_eq!(bob.texts(&cid).last().unwrap(), "four");

    // Deleting a placeholder drops its queue row, and nothing comes back later.
    set_identity(&bob, &wrong);
    alice.call("send_text", json!({"conversation_id": cid, "text": "five"}));
    alice.sync();
    bob.sync();
    let gone = placeholders(&bob)[0]["id"].as_str().unwrap().to_string();
    bob.call("delete_local_message", json!({"message_id": gone}));
    set_identity(&bob, &real);
    bob.call("retry_decrypt", json!({"message_id": "none"}));
    assert_eq!(count(&bob, "undecrypted"), 0);
    assert!(!bob.texts(&cid).contains(&"five".to_string()));
}

#[test]
fn group_membership_and_files() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let (bname, cname) = (uname("bob"), uname("carol"));
    let (bob, _) = register(&e, &bname);
    let (carol, _) = register(&e, &cname);
    let b = alice.call("resolve_contact", json!({"username": bname}));
    let c = alice.call("resolve_contact", json!({"username": cname}));
    let g = alice.call("create_group", json!({"title": "Наши", "member_ids": [b["user_id"], c["user_id"]]}));
    let gid = g["id"].as_str().unwrap().to_string();
    alice.call("send_text", json!({"conversation_id": gid, "text": "всем привет"}));
    alice.sync();
    bob.sync();
    carol.sync();
    assert_eq!(bob.texts(&gid), vec!["всем привет"]);
    assert_eq!(carol.texts(&gid), vec!["всем привет"]);
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": gid}))["title"], "Наши");

    // Carol is removed; later messages do not reach her.
    alice.call("group_set_members", json!({"conversation_id": gid, "member_ids": [b["user_id"]]}));
    alice.call("send_text", json!({"conversation_id": gid, "text": "без Кэрол"}));
    alice.sync();
    bob.sync();
    carol.sync();
    assert_eq!(bob.texts(&gid), vec!["всем привет", "Тест был исключён владельцем Тест", "без Кэрол"]);
    assert_eq!(carol.texts(&gid), vec!["всем привет"]);
    assert_eq!(carol.call("get_conversation", json!({"conversation_id": gid}))["left"], true);
    assert!(carol.try_call("send_text", json!({"conversation_id": gid, "text": "x"})).is_err());

    // Encrypted file: Bob downloads and gets identical bytes.
    let src = std::env::temp_dir().join(format!("nc-e2e-{}.bin", uuid::Uuid::new_v4()));
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let m = alice.call("send_file", json!({"conversation_id": gid, "path": src.to_string_lossy(), "mime": "application/octet-stream"}));
    alice.sync();
    bob.sync();
    let path = bob.call("download_file", json!({"message_id": m["id"]}))["path"].as_str().unwrap().to_string();
    assert_eq!(std::fs::read(path).unwrap(), data);

    // Bob leaves; Alice is alone and sending reports no recipients.
    bob.call("group_leave", json!({"conversation_id": gid}));
    alice.sync();
    let ag = alice.call("get_conversation", json!({"conversation_id": gid}));
    assert_eq!(ag["member_count"], 1, "{ag}");
}

#[test]
fn checklist_widget_roundtrip() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let b = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    let body = "- [ ] Купить молоко\n- [ ] Хлеб";
    let sent = alice.call("send_text", json!({"conversation_id": cid, "text": body}));
    let id = sent["id"].as_str().unwrap();
    alice.sync();
    bob.sync();
    let seen = bob.messages(&cid).into_iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(seen["text"], body);
    assert_eq!(seen["widget"]["items"][1]["checked"], false);
    assert!(bob.try_call("set_checklist_item", json!({"message_id": id, "index": 1, "checked": true})).is_err());
    assert!(alice.try_call("set_checklist_item", json!({"message_id": id, "index": 2, "checked": true})).is_err());
    let changed = alice.call("set_checklist_item", json!({"message_id": id, "index": 1, "checked": true}));
    assert_eq!(changed["widget"]["items"][1]["checked"], true);
    alice.sync();
    bob.sync();
    let seen = bob.messages(&cid).into_iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(seen["text"], "- [ ] Купить молоко\n- [x] Хлеб");
    assert_eq!(seen["widget"]["items"][0]["checked"], false);
    assert_eq!(seen["widget"]["items"][1]["checked"], true);
}

#[test]
fn edit_message_roundtrip() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let contact = alice.call("resolve_contact", json!({"username": bname, "first_name": "Боб"}));
    let conv = alice.call("open_direct", json!({"user_id": contact["user_id"]}));
    let cid = conv["id"].as_str().unwrap().to_string();

    let sent = alice.call("send_text", json!({"conversation_id": cid, "text": "опечтка"}));
    let id = sent["id"].as_str().unwrap().to_string();
    alice.sync();
    bob.sync();
    // Only the sender edits; an empty text is refused.
    assert!(bob.try_call("edit_message", json!({"message_id": id, "text": "чужое"})).is_err());
    assert!(alice.try_call("edit_message", json!({"message_id": id, "text": "  "})).is_err());
    let edited = alice.call("edit_message", json!({"message_id": id, "text": "опечатка исправлена"}));
    assert_eq!(edited["text"], "опечатка исправлена");
    assert_eq!(edited["edited"], true);
    alice.sync();
    bob.sync();
    let seen = bob.messages(&cid).into_iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(seen["text"], "опечатка исправлена", "{seen}");
    assert_eq!(seen["edited"], true);
    // A forged edit control from the other side changes nothing.
    bob.core.as_ref().unwrap().inner.enqueue_control(&cid, "edit", json!({"id": id, "text": "подделка"})).unwrap();
    bob.sync();
    alice.sync();
    let mine = alice.messages(&cid).into_iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(mine["text"], "опечатка исправлена");
    let list = bob.call("list_conversations", json!({}));
    assert!(list.to_string().contains("опечатка исправлена"), "the chat preview follows the edit: {list}");
}

#[test]
fn delete_everywhere_and_forward() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);

    let contact = alice.call("resolve_contact", json!({"username": bname, "first_name": "Боб"}));
    let conv = alice.call("open_direct", json!({"user_id": contact["user_id"]}));
    let cid = conv["id"].as_str().unwrap().to_string();

    // "Delete for everyone" removes the message on both sides; deleting somebody
    // else's message is rejected. A replayed delete control stays a no-op.
    alice.call("send_text", json!({"conversation_id": cid, "text": "это удалим"}));
    alice.sync();
    bob.sync();
    let doomed = bob.messages(&cid).last().unwrap()["id"].as_str().unwrap().to_string();
    assert!(bob.try_call("delete_everywhere", json!({"message_id": doomed})).is_err());
    bob.core.as_ref().unwrap().inner.enqueue_control(&cid, "delete", json!({"id": doomed})).unwrap();
    bob.sync();
    alice.sync();
    assert!(alice.messages(&cid).iter().any(|m| m["id"] == doomed), "a peer cannot delete our messages");
    // A full disk / failed outbox write must keep the original message intact.
    alice.core.as_ref().unwrap().inner.db().conn.execute_batch(
        "CREATE TEMP TRIGGER fail_delete_control BEFORE INSERT ON outbox WHEN NEW.visible=0 BEGIN SELECT RAISE(ABORT, 'test outbox failure'); END;"
    ).unwrap();
    assert!(alice.try_call("delete_everywhere", json!({"message_id": doomed})).is_err());
    assert!(alice.messages(&cid).iter().any(|m| m["id"] == doomed));
    alice.core.as_ref().unwrap().inner.db().conn.execute_batch("DROP TRIGGER fail_delete_control").unwrap();
    alice.call("delete_everywhere", json!({"message_id": doomed}));
    assert!(alice.messages(&cid).iter().all(|m| m["id"] != doomed));
    alice.sync();
    bob.sync();
    assert!(bob.messages(&cid).iter().all(|m| m["id"] != doomed));
    bob.core.as_ref().unwrap().inner.db().conn.execute("DELETE FROM kv WHERE k='cursor'", []).unwrap();
    bob.sync();
    assert!(bob.messages(&cid).iter().all(|m| m["id"] != doomed));

    // A delayed original must not reappear if its delete arrived first.
    let delayed = {
        let inner = &alice.core.as_ref().unwrap().inner;
        let _cycle = inner.cycle_lock.lock().unwrap();
        let m = alice.call("send_text", json!({"conversation_id": cid, "text": "задержанное"}));
        inner.db().conn.execute("UPDATE outbox SET next_at=?2 WHERE id=?1", rusqlite::params![m["id"].as_str().unwrap(), i64::MAX]).unwrap();
        inner.enqueue_control(&cid, "delete", json!({"id": m["id"]})).unwrap();
        m
    };
    alice.sync();
    bob.sync();
    alice.core.as_ref().unwrap().inner.db().conn.execute("UPDATE outbox SET next_at=0 WHERE id=?1", [delayed["id"].as_str().unwrap()]).unwrap();
    alice.sync();
    bob.sync();
    assert!(bob.messages(&cid).iter().all(|m| m["id"] != delayed["id"]));
    alice.call("delete_local_message", json!({"message_id": delayed["id"]}));

    // Bob forwards Alice's text and file into a group where Carol is a member
    // but the source chat is not. The copy keeps the author's name; the file is
    // uploaded as a separate encrypted attachment so Carol can download it.
    let cname = uname("carol");
    let (carol, _) = register(&e, &cname);
    let car = alice.call("resolve_contact", json!({"username": cname}));
    let g = alice.call("create_group", json!({"title": "Цель", "member_ids": [contact["user_id"], car["user_id"]]}));
    let gid = g["id"].as_str().unwrap().to_string();

    alice.call("send_text", json!({"conversation_id": gid, "text": "тема группы"}));
    alice.call("send_text", json!({"conversation_id": cid, "text": "перешли это"}));
    let src = std::env::temp_dir().join(format!("nc-e2e-{}.bin", uuid::Uuid::new_v4()));
    let data: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let fm = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "application/octet-stream"}));
    alice.sync();
    bob.sync();
    carol.sync();
    // The file must be downloaded before it can be forwarded.
    assert!(bob.try_call("forward_message", json!({"message_id": fm["id"], "conversation_id": gid})).is_err());
    bob.call("download_file", json!({"message_id": fm["id"]}));

    let texts = bob.messages(&cid);
    let txt = texts.iter().find(|m| m["text"] == "перешли это").unwrap();
    bob.call("forward_message", json!({"message_id": txt["id"], "conversation_id": gid}));
    let fwd_file = bob.call("forward_message", json!({"message_id": fm["id"], "conversation_id": gid}));
    // The forwarding device can open its own copy even before upload.
    let local = bob.call("download_file", json!({"message_id": fwd_file["id"]}));
    assert_eq!(std::fs::read(local["path"].as_str().unwrap()).unwrap(), data);
    assert_ne!(fwd_file["id"], fm["id"]);
    assert!(fwd_file["fwd"]["name"].as_str().unwrap().len() > 0, "{fwd_file:?}");
    bob.sync();
    carol.sync();

    let gmsgs = carol.messages(&gid);
    let fwd = gmsgs.iter().find(|m| m["id"] == fwd_file["id"]).unwrap_or_else(|| panic!("forwarded file missing: {gmsgs:?}"));
    assert!(fwd["fwd"]["name"].as_str().unwrap().len() > 0);
    let dl = carol.call("download_file", json!({"message_id": fwd["id"]}));
    assert_eq!(std::fs::read(dl["path"].as_str().unwrap()).unwrap(), data);
    assert!(gmsgs.iter().any(|m| m["text"] == "перешли это" && m["fwd"]["name"].is_string()));
}

#[test]
fn linked_device_and_recovery() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("bob");
    let (bob, bob_code) = register(&e, &bname);

    // Second device for Alice: the password alone restores the account keys from the server copy.
    let alice2 = Client::new();
    alice2.call(
        "login",
        json!({"server": e.server, "username": aname, "password": "correct horse battery", "device_name": "phone", "platform": "android"}),
    );
    alice.sync();
    assert_eq!(alice.call("devices", json!({}))["devices"].as_array().unwrap().len(), 2);

    let b = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    let a = bob.call("resolve_contact", json!({"username": aname}));
    assert_eq!(bob.call("open_direct", json!({"user_id": a["user_id"]}))["id"].as_str().unwrap(), cid);
    bob.call("send_text", json!({"conversation_id": cid, "text": "двум устройствам"}));
    bob.sync();
    alice.sync();
    alice2.sync();
    assert_eq!(alice.texts(&cid), vec!["двум устройствам"]);
    assert_eq!(alice2.texts(&cid), vec!["двум устройствам"]);

    // A message from the secondary shows as outgoing on the primary.
    alice2.call("send_text", json!({"conversation_id": cid, "text": "с телефона"}));
    alice2.sync();
    alice.sync();
    let last = alice.messages(&cid).last().unwrap().clone();
    assert_eq!(last["text"], "с телефона");
    assert_eq!(last["outgoing"], true);

    // Bob recovers his account: Alice must see the key change and cannot send until she accepts.
    let bob2 = Client::new();
    bob2.call(
        "recover",
        json!({"server": e.server, "username": bname, "recovery_code": bob_code, "new_password": "new long password", "device_name": "new", "platform": "windows"}),
    );
    // The roster event is delivered asynchronously. Wait for the changed identity to
    // be visible before checking the send guard; do not enqueue an unsafe probe message.
    for _ in 0..30 {
        alice.sync();
        let conv = alice.call("get_conversation", json!({"conversation_id": cid}));
        if conv["key_changed_users"].as_array().is_some_and(|users| !users.is_empty()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let err = alice.try_call("send_text", json!({"conversation_id": cid, "text": "кто ты?"})).unwrap_err();
    assert_eq!(err.code(), "key_changed");
    alice.call("accept_key_change", json!({"user_id": uid(&bob2)}));
    alice.call("send_text", json!({"conversation_id": cid, "text": "снова привет"}));
    alice.sync();
    bob2.sync();
    // The encrypted backup may already have restored earlier messages on the
    // recovered device. New traffic must arrive, but the rejected unsafe probe must not.
    let received = bob2.texts(&cid);
    assert_eq!(received.last().map(String::as_str), Some("снова привет"));
    assert!(!received.iter().any(|text| text == "кто ты?"));
    // The old device is revoked.
    assert!(bob.try_call("sync_now", json!({})).is_err() || !bob.call("status", json!({}))["logged_in"].as_bool().unwrap());
}

#[test]
fn qr_login_history_and_two_factor() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let (bob, _) = register(&e, &uname("bob"));
    let b = alice.call("resolve_contact", json!({"username": bob.call("status", json!({}))["username"]}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    alice.call("send_text", json!({"conversation_id": cid, "text": "старая переписка"}));
    alice.sync();

    // The computer shows a QR code, the phone approves it: keys and history move over.
    let pc = Client::new();
    let qr = pc.call("qr_login_start", json!({"server": e.server, "device_name": "pc", "platform": "windows"}))["qr"].as_str().unwrap().to_string();
    assert_eq!(pc.call("qr_login_poll", json!({}))["status"], "pending");
    alice.call("qr_login_approve", json!({"qr": qr}));
    assert_eq!(pc.call("qr_login_poll", json!({}))["status"], "approved");
    assert_eq!(pc.texts(&cid), vec!["старая переписка"]);

    // Two-factor sign-in: the code arrives in the system chat of the signed-in devices.
    alice.call("set_two_factor", json!({"enabled": true}));
    let third = Client::new();
    let login = json!({"server": e.server, "username": aname, "password": "correct horse battery", "device_name": "tablet", "platform": "android"});
    assert!(third.try_call("login", login.clone()).unwrap_err().is_api("code_required"));
    alice.sync();
    let code = alice.texts("neochat-system").into_iter().rev().find_map(|notice| {
        let code = notice.strip_prefix("Код для входа: ")?.lines().next()?;
        (code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())).then(|| code.to_string())
    }).expect("missing sign-in code notice");
    let mut with_code = login.clone();
    with_code["code"] = code.into();
    third.call("login", with_code);
    assert_eq!(third.texts(&cid), vec!["старая переписка"]);
}

#[test]
fn profile_name_nickname_and_number() {
    let Some(e) = env() else { return };
    let nick = format!("DimSimd_{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
    // Through the test mailbox: the server refuses a registration without a confirmed address.
    let (dima, _) = register_named(&e, &nick, "Дмитрий");
    let st = dima.call("status", json!({}));
    assert_eq!(st["username"], nick.as_str());
    assert_eq!(st["display_name"], "Дмитрий");
    assert!(st["number"].as_str().unwrap().parse::<u64>().unwrap() > 100000);

    // The nickname is found in any letter case and shows as typed, with the profile name.
    let (other, _) = register(&e, &uname("other"));
    let c = other.call("resolve_contact", json!({"username": nick.to_lowercase()}));
    assert_eq!(c["username"], nick.as_str());
    assert_eq!(c["display_name"], "Дмитрий");

    dima.call("set_profile", json!({"display_name": "Дима"}));
    other.sync();
    let c = other.call("list_contacts", json!({}))[0].clone();
    assert_eq!(c["display_name"], "Дима");
}

#[test]
fn published_update_is_signed_and_downloads() {
    if env().is_none() {
        return;
    }
    // Uses the default server; skipped while nothing is published there.
    let c = Client::new();
    let p = json!({"platform": "android", "version": "0.0.1"});
    let check = c.call("check_update", p.clone());
    if check["available"] != json!(true) {
        return;
    }
    let got = c.call("download_update", p);
    assert_eq!(got["version"], check["version"]);
    assert_eq!(std::fs::metadata(got["path"].as_str().unwrap()).unwrap().len(), check["size"].as_u64().unwrap());
    assert_eq!(c.call("check_update", json!({"platform": "android", "version": check["version"]}))["available"], json!(false));
}

#[test]
fn password_sign_in_gets_latest_history() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let (bob, _) = register(&e, &uname("bob"));
    let b = alice.call("resolve_contact", json!({"username": bob.call("status", json!({}))["username"]}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    alice.sync();
    // Sent after the last history upload: the copy on the server does not have it yet.
    alice.call("send_text", json!({"conversation_id": cid, "text": "только что"}));
    alice.sync();

    let pc = Client::new();
    pc.call("login", json!({"server": e.server, "username": aname, "password": "correct horse battery", "device_name": "pc", "platform": "windows"}));
    // Alice's device learns about the new device and uploads at once; the PC merges the fresh copy.
    alice.sync();
    pc.sync();
    assert_eq!(pc.texts(&cid), vec!["только что"]);
    assert!(pc.texts("neochat-system").iter().any(|t| t.contains("Вход на новом устройстве")));
}

/// Live delivery over the event socket: NEOCHAT_E2E_LIVE=1 cargo test --test e2e live_latency -- --nocapture
#[test]
fn live_latency() {
    let Some(e) = env() else { return };
    if std::env::var("NEOCHAT_E2E_LIVE").is_err() {
        return;
    }
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let b = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    alice.call("send_text", json!({"conversation_id": cid, "text": "прогрев"}));
    let wait = |c: &Client, n: usize| {
        let t = std::time::Instant::now();
        while c.texts(&cid).len() < n {
            assert!(t.elapsed().as_secs() < 30, "не дошло");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        t.elapsed()
    };
    wait(&bob, 1);
    for i in 0..3 {
        let t = std::time::Instant::now();
        alice.call("send_text", json!({"conversation_id": cid, "text": format!("сообщение {i}")}));
        wait(&bob, i + 2);
        let sent = alice.messages(&cid).last().unwrap()["status"].clone();
        println!("доставка {i}: {:?} (статус у отправителя: {sent})", t.elapsed());
    }
}

#[test]
fn groups_admins_tags_polls_and_channels() {
    let Some(e) = env() else { return };
    let users: Vec<(Client, String)> = (0..4).map(|i| {
        let name = uname(&format!("u{i}"));
        (register(&e, &name).0, name)
    }).collect();
    let [(owner, _), (admin, an), (bob, bn), (carol, cn)] = <[_; 4]>::try_from(users).ok().unwrap();
    let id = |c: &Client, n: &str| c.call("resolve_contact", json!({"username": n}))["user_id"].as_str().unwrap().to_string();
    let (a, b) = (id(&owner, &an), id(&owner, &bn));
    let c = id(&admin, &cn);
    let g = owner.call("create_group", json!({"title": "Команда", "member_ids": [a, b], "admin_ids": [a]}));
    let gid = g["id"].as_str().unwrap().to_string();
    assert_eq!(g["role"], "owner");

    // The admin adds Carol; Bob and Carol verify the admin-signed state through the chain.
    admin.sync();
    // Clients send everyone except the caller: the admin must stay a member and an admin.
    let got = admin.call("group_set_members", json!({"conversation_id": gid, "member_ids": [uid(&owner), b, c]}));
    assert_eq!(got["role"], "admin");
    assert_eq!(got["member_count"], 4);
    bob.sync();
    carol.sync();
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": gid}))["member_count"], 4);
    assert_eq!(carol.call("get_conversation", json!({"conversation_id": gid}))["role"], "member");
    // A member cannot change the list, an admin cannot remove another admin or name one.
    assert!(bob.try_call("group_set_members", json!({"conversation_id": gid, "member_ids": [a, b]})).is_err());

    // A group photo from the owner reaches members, including one added later, and can be removed.
    let photo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/avatar.jpg");
    owner.sync();
    let set = owner.call("group_set_avatar", json!({"conversation_id": gid, "path": photo}));
    assert_eq!(std::fs::read(set["avatar_path"].as_str().unwrap()).unwrap(), include_bytes!("fixtures/avatar.jpg"));
    owner.sync();
    bob.sync();
    carol.sync();
    for m in [&bob, &carol] {
        let got = m.call("get_conversation", json!({"conversation_id": gid}));
        assert_eq!(std::fs::read(got["avatar_path"].as_str().unwrap()).unwrap(), include_bytes!("fixtures/avatar.jpg"));
    }
    assert!(bob.try_call("group_set_avatar", json!({"conversation_id": gid, "path": photo})).is_err());
    assert!(owner.try_call("group_set_avatar", json!({"conversation_id": gid, "path": PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")})).is_err());
    owner.call("group_set_avatar", json!({"conversation_id": gid, "path": ""}));
    owner.sync();
    bob.sync();
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": gid}))["avatar_path"], "");

    // Tags and info from an admin reach everyone; a member's attempt is refused locally.
    owner.sync();
    owner.call("group_set_tag", json!({"conversation_id": gid, "user_id": b, "tag": "Модератор"}));
    owner.call("group_set_info", json!({"conversation_id": gid, "description": "Обсуждаем релиз"}));
    owner.sync();
    bob.sync();
    let bc = bob.call("get_conversation", json!({"conversation_id": gid}));
    assert_eq!(bc["description"], "Обсуждаем релиз");
    assert_eq!(bc["tags"][&b], "Модератор");
    assert!(bob.try_call("group_set_tag", json!({"conversation_id": gid, "user_id": b, "tag": "Босс"})).is_err());

    // Polls: Bob votes, the owner sees it.
    let poll = owner.call("send_poll", json!({"conversation_id": gid, "question": "Когда релиз?", "options": ["Сегодня", "Завтра"]}));
    owner.sync();
    bob.sync();
    bob.call("vote_poll", json!({"message_id": poll["id"], "choices": [1]}));
    bob.sync();
    owner.sync();
    let p = owner.messages(&gid).into_iter().find(|m| m["id"] == poll["id"]).unwrap();
    assert_eq!(p["poll"]["options"][1]["votes"], 1, "{p}");

    // Only admins post when the owner closes the group for members.
    owner.call("group_set_settings", json!({"conversation_id": gid, "members_can_send": false}));
    bob.sync();
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": gid}))["can_send"], false);
    assert!(bob.try_call("send_text", json!({"conversation_id": gid, "text": "можно?"})).is_err());

    // Channel: subscribers read, only the owner posts, posts are signed by the channel.
    let ch = owner.call("create_group", json!({"title": "Новости", "kind": "channel", "member_ids": [b]}));
    let chid = ch["id"].as_str().unwrap().to_string();
    owner.call("send_text", json!({"conversation_id": chid, "text": "Первый пост"}));
    owner.sync();
    bob.sync();
    let bch = bob.call("get_conversation", json!({"conversation_id": chid}));
    assert_eq!(bch["kind"], "channel");
    assert_eq!(bch["can_send"], false);
    let posts = bob.messages(&chid);
    assert_eq!(posts.last().unwrap()["text"], "Первый пост");
    assert_eq!(posts.last().unwrap()["sender_name"], "Новости");
}

#[test]
fn group_service_lines_and_mute() {
    let Some(e) = env() else { return };
    let users: Vec<(Client, String)> = (0..4).map(|i| {
        let name = uname(&format!("s{i}"));
        (register(&e, &name).0, name)
    }).collect();
    let [(owner, _), (admin, an), (bob, bn), (carol, cn)] = <[_; 4]>::try_from(users).ok().unwrap();
    let id = |c: &Client, n: &str| c.call("resolve_contact", json!({"username": n}))["user_id"].as_str().unwrap().to_string();
    let (a, b) = (id(&owner, &an), id(&owner, &bn));
    let c = id(&admin, &cn);
    let gid = owner.call("create_group", json!({"title": "Служебные", "member_ids": [a, b], "admin_ids": [a]}))["id"].as_str().unwrap().to_string();
    let lines = |x: &Client| -> Vec<String> { x.messages(&gid).iter().filter(|m| m["kind"] == "service").filter_map(|m| m["text"].as_str().map(str::to_string)).collect() };

    // An admin adds Carol: everyone, Carol included, sees who did it.
    admin.sync();
    admin.call("group_set_members", json!({"conversation_id": gid, "member_ids": [uid(&owner), b, c]}));
    admin.sync();
    owner.sync();
    bob.sync();
    carol.sync();
    assert!(lines(&admin).last().unwrap().ends_with("был добавлен вами"), "{:?}", lines(&admin));
    assert!(lines(&bob).last().unwrap().ends_with("был добавлен администратором Тест"), "{:?}", lines(&bob));
    assert_eq!(lines(&carol).last().unwrap(), "Вы были добавлены администратором Тест");
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": gid}))["unread"], 0);

    // The owner removes her; the rest read it.
    owner.sync();
    owner.call("group_set_members", json!({"conversation_id": gid, "member_ids": [a, b]}));
    owner.sync();
    admin.sync();
    bob.sync();
    assert_eq!(lines(&bob).last().unwrap(), "Тест был исключён владельцем Тест");
    assert!(lines(&owner).last().unwrap().ends_with("был исключён вами"));

    // Muting: ordinary members cannot, the owner can; the muted member cannot write.
    assert!(bob.try_call("group_mute", json!({"conversation_id": gid, "user_id": a, "minutes": 60})).is_err());
    owner.call("group_mute", json!({"conversation_id": gid, "user_id": b, "minutes": 60}));
    owner.sync();
    bob.sync();
    admin.sync();
    let bc = bob.call("get_conversation", json!({"conversation_id": gid}));
    assert_eq!(bc["can_send"], false);
    assert_ne!(bc["muted"], 0);
    assert_eq!(bc["notice"], "Вам запретили писать в этой группе");
    assert!(bob.try_call("send_text", json!({"conversation_id": gid, "text": "можно?"})).is_err());
    assert!(lines(&bob).last().unwrap().starts_with("Вы были заглушены владельцем Тест до "), "{:?}", lines(&bob));
    let seen = admin.call("get_conversation", json!({"conversation_id": gid}));
    assert!(seen["members"].as_array().unwrap().iter().any(|m| m["user_id"] == b.as_str() && m["muted_until"].as_i64().unwrap() > 0));
    assert!(admin.try_call("group_mute", json!({"conversation_id": gid, "user_id": uid(&owner), "minutes": 60})).is_err());

    // Released: writing works again and the group is told.
    owner.call("group_mute", json!({"conversation_id": gid, "user_id": b, "minutes": 0}));
    owner.sync();
    bob.sync();
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": gid}))["can_send"], true);
    bob.call("send_text", json!({"conversation_id": gid, "text": "снова пишу"}));
    assert_eq!(lines(&bob).last().unwrap(), "Владелец Тест снял ограничение с вас");
}

#[test]
fn profile_style_reaches_other_people() {
    let Some(e) = env() else { return };
    let (an, bn) = (uname("sa"), uname("sb"));
    let (alice, _) = register(&e, &an);
    let (bob, _) = register(&e, &bn);
    let b = alice.call("resolve_contact", json!({"username": bn}))["user_id"].as_str().unwrap().to_string();
    let a = bob.call("resolve_contact", json!({"username": an}))["user_id"].as_str().unwrap().to_string();
    let cid = alice.call("open_direct", json!({"user_id": b}))["id"].as_str().unwrap().to_string();
    bob.call("open_direct", json!({"user_id": a}));
    let gid = alice.call("create_group", json!({"title": "Цвета", "member_ids": [b]}))["id"].as_str().unwrap().to_string();

    // Nothing chosen yet: empty strings, not missing fields.
    assert_eq!(bob.call("user_profile", json!({"user_id": a}))["name_color"], "");
    assert!(alice.try_call("set_profile", json!({"name_color": "red"})).is_err());
    assert!(alice.try_call("set_profile", json!({"header": "#111111,#222222,#333333,#444444"})).is_err());

    alice.call("set_profile", json!({"name_color": "#FF8800", "header": "#112233,#445566"}));
    alice.sync();
    bob.sync();
    let status = alice.call("status", json!({}));
    assert_eq!((status["name_color"].as_str(), status["header"].as_str()), (Some("#ff8800"), Some("#112233,#445566")));
    let profile = bob.call("user_profile", json!({"user_id": a}));
    assert_eq!((profile["name_color"].as_str(), profile["header"].as_str()), (Some("#ff8800"), Some("#112233,#445566")));

    // Where names are shown: messages, quotes, members and the title of a direct chat.
    let first = alice.call("send_text", json!({"conversation_id": cid, "text": "привет"}));
    alice.call("send_text", json!({"conversation_id": gid, "text": "в группе"}));
    alice.sync();
    bob.sync();
    let reply = bob.call("send_text", json!({"conversation_id": cid, "text": "ответ", "reply_to": first["id"]}));
    bob.sync();
    alice.sync();
    let seen = bob.messages(&cid);
    assert_eq!(seen[0]["sender_color"], "#ff8800");
    assert_eq!(seen.iter().find(|m| m["id"] == reply["id"]).unwrap()["reply_to"]["sender_color"], "#ff8800");
    assert_eq!(bob.messages(&gid).last().unwrap()["sender_color"], "#ff8800");
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": cid}))["title_color"], "#ff8800");
    let members = bob.call("get_conversation", json!({"conversation_id": gid}))["members"].clone();
    assert_eq!(members.as_array().unwrap().iter().find(|m| m["user_id"] == a.as_str()).unwrap()["name_color"], "#ff8800");
    // My own messages carry my own colour too.
    assert_eq!(alice.messages(&cid)[0]["sender_color"], "#ff8800");
    assert_eq!(alice.messages(&cid).iter().find(|m| m["id"] == reply["id"]).unwrap()["sender_color"], "");

    // Clearing goes back to the default everywhere.
    alice.call("set_profile", json!({"name_color": "", "header": ""}));
    alice.sync();
    bob.sync();
    assert_eq!(bob.messages(&cid)[0]["sender_color"], "");
    assert_eq!(bob.call("user_profile", json!({"user_id": a}))["header"], "");
}

#[test]
fn video_keeps_poster_and_length() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let contact = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": contact["user_id"]}))["id"].as_str().unwrap().to_string();
    bob.call("resolve_contact", json!({"username": aname}));
    bob.call("open_direct", json!({"user_id": uid(&alice)}));

    let src = std::env::temp_dir().join(format!("nc-e2e-{}.mp4", uuid::Uuid::new_v4()));
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let sent = alice.call(
        "send_file",
        json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "video/mp4", "name": "clip.mp4",
               "thumb": "AAAA", "width": 1920, "height": 1080, "duration": 12_345, "caption": "смотри"}),
    );
    assert_eq!(sent["file"]["video"], true, "{sent:?}");
    assert_eq!(sent["file"]["duration"], 12_345);
    assert_eq!(sent["file"]["image"], false);
    // Sent "as a file", a video has neither poster nor length and stays an ordinary file.
    let plain = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "video/mp4", "name": "plain.mp4"}));
    assert_eq!(plain["file"]["video"], false, "{plain:?}");
    // A duration without a video or audio type is dropped.
    let other = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "application/zip", "duration": 5000}));
    assert!(other["file"]["duration"].is_null() && other["file"]["video"] == false, "{other:?}");
    alice.sync();
    bob.sync();

    let got = bob.messages(&cid);
    let m = got.iter().find(|m| m["file"]["name"] == "clip.mp4").unwrap_or_else(|| panic!("video missing: {got:?}"));
    assert_eq!(m["file"]["video"], true);
    assert_eq!(m["file"]["duration"], 12_345);
    assert_eq!(m["file"]["thumb"], "AAAA");
    assert_eq!((m["file"]["width"].as_u64(), m["file"]["height"].as_u64()), (Some(1920), Some(1080)));
    assert_eq!(m["text"], "смотри");
    // The last message of the chat is the audio file; the video was the one before it.
    let chats = alice.call("list_conversations", json!({}));
    assert!(chats.as_array().unwrap().iter().any(|c| c["id"] == cid && c["last_preview"].as_str().unwrap_or("").starts_with("📎")), "{chats:?}");
    let dl = bob.call("download_file", json!({"message_id": m["id"]}));
    assert_eq!(std::fs::read(dl["path"].as_str().unwrap()).unwrap(), data);
}

#[test]
fn conversation_copy_protection() {
    let Some(e) = env() else { return };
    let aname = uname("copy_alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("copy_bob");
    let (mut bob, _) = register(&e, &bname);
    alice.call("resolve_contact", json!({"username": bname}));
    let chat = alice.call("open_direct", json!({"user_id": uid(&bob)}));
    let cid = chat["id"].as_str().unwrap();
    assert_eq!(chat["copy_protection"]["forward"]["blocked"], false);
    let message = alice.call("send_text", json!({"conversation_id": cid, "text": "Проверка запретов"}));
    let src = alice.dir.join("test-file");
    std::fs::write(&src, b"test attachment").unwrap();
    let file = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "application/octet-stream"}));
    alice.sync();
    bob.sync();
    let settings = |rule, action, revision| json!({"conversation_id": cid, "rule": rule, "action": action, "revision": revision});
    let chat_params = json!({"conversation_id": cid});
    let forward = json!({"message_id": message["id"], "conversation_id": cid});
    let saved = json!({"message_id": message["id"]});
    let file_params = json!({"message_id": file["id"]});
    let external = json!({"message_id": file["id"], "external": true});
    let dest = bob.dir.join("exported-file");
    let export = json!({"message_id": file["id"], "dest": dest.to_string_lossy()});

    alice.call("set_copy_protection", settings("forward", "block", 0));
    bob.sync();
    bob.reopen();
    assert_eq!(bob.call("get_conversation", chat_params.clone())["copy_protection"]["forward"]["blocked"], true);
    assert!(bob.try_call("forward_message", forward.clone()).is_err());
    assert!(bob.try_call("save_message", saved.clone()).is_err());
    assert!(bob.try_call("set_copy_protection", settings("forward", "allow", 1)).is_err());
    assert_eq!(bob.call("set_copy_protection", settings("forward", "request", 1))["copy_protection"]["forward"]["requested"], true);
    alice.sync();
    let pending = alice.call("get_conversation", chat_params.clone());
    assert_eq!(pending["copy_permission_requested"], true);
    assert_eq!(pending["copy_protection"]["forward"]["mine"], true);

    bob.call("set_copy_protection", settings("copy", "block", 2));
    alice.sync();
    alice.call("set_copy_protection", settings("forward", "allow", 3));
    bob.sync();
    assert_eq!(bob.call("get_conversation", chat_params.clone())["copy_protection"]["forward"]["requested"], false);
    assert!(bob.try_call("download_file", external.clone()).is_err());
    assert!(bob.try_call("export_file", export.clone()).is_err());
    assert!(!dest.exists());
    assert!(bob.try_call("save_message", saved).is_err());
    let got = bob.call("download_file", file_params);
    assert_eq!(std::fs::read(got["path"].as_str().unwrap()).unwrap(), b"test attachment");
    bob.call("forward_message", forward);

    bob.call("set_copy_protection", settings("screenshot", "block", 4));
    alice.sync();
    assert_eq!(alice.call("get_conversation", chat_params)["copy_protection"]["screenshot"]["blocked"], true);
    bob.call("set_copy_protection", settings("copy", "allow", 5));
    bob.call("download_file", external);
    bob.call("export_file", export);
    assert_eq!(std::fs::read(dest).unwrap(), b"test attachment");
}

#[test]
fn files_up_to_50_mib_travel() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let contact = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": contact["user_id"]}))["id"].as_str().unwrap().to_string();
    bob.call("resolve_contact", json!({"username": aname}));
    bob.call("open_direct", json!({"user_id": uid(&alice)}));

    // Above the old 25 MiB limit, below the new 50 MiB one.
    let src = std::env::temp_dir().join(format!("nc-e2e-{}.bin", uuid::Uuid::new_v4()));
    let data: Vec<u8> = (0..(40u32 << 20)).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "application/octet-stream", "name": "big.bin"}));
    // One byte over the limit is refused before anything is encrypted.
    let over = std::env::temp_dir().join(format!("nc-e2e-{}.bin", uuid::Uuid::new_v4()));
    std::fs::File::create(&over).unwrap().set_len((50 << 20) + 1).unwrap();
    assert!(alice.try_call("send_file", json!({"conversation_id": cid, "path": over.to_string_lossy(), "mime": "application/octet-stream"})).is_err());
    alice.sync();
    bob.sync();
    let m = bob.messages(&cid).into_iter().find(|m| m["file"]["name"] == "big.bin").expect("big file missing");
    let dl = bob.call("download_file", json!({"message_id": m["id"]}));
    assert!(std::fs::read(dl["path"].as_str().unwrap()).unwrap() == data);
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&over);
}

#[test]
fn voice_and_circle_messages() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let contact = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": contact["user_id"]}))["id"].as_str().unwrap().to_string();
    bob.call("resolve_contact", json!({"username": aname}));
    bob.call("open_direct", json!({"user_id": uid(&alice)}));

    let src = std::env::temp_dir().join(format!("nc-e2e-{}.m4a", uuid::Uuid::new_v4()));
    let data: Vec<u8> = (0..40_000u32).map(|i| (i % 241) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let wave = "!!not base64!!";
    let wave64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [1u8, 40, 200, 90, 3]);
    let voice = alice.call(
        "send_file",
        json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "audio/mp4", "name": "voice.m4a", "kind": "voice", "wave": wave64, "duration": 7_300}),
    );
    assert_eq!(voice["file"]["voice"], true, "{voice:?}");
    assert_eq!(voice["file"]["duration"], 7_300);
    assert_eq!(voice["file"]["wave"], wave64);
    assert_eq!(voice["file"]["video"], false);
    // A kind that does not match the type is dropped, and so is a waveform that is not base64.
    let wrong = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "video/mp4", "kind": "voice", "wave": wave64}));
    assert!(wrong["file"]["voice"] == false && wrong["file"]["wave"].is_null(), "{wrong:?}");
    let junk = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "audio/mp4", "kind": "voice", "wave": wave}));
    assert!(junk["file"]["voice"] == true && junk["file"]["wave"].is_null(), "{junk:?}");
    let circle = alice.call(
        "send_file",
        json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "video/mp4", "name": "circle.mp4", "kind": "circle", "thumb": "AAAA", "width": 480, "height": 480, "duration": 12_000}),
    );
    assert_eq!((circle["file"]["circle"].clone(), circle["file"]["video"].clone()), (json!(true), json!(false)), "{circle:?}");
    alice.sync();
    bob.sync();

    let got = bob.messages(&cid);
    let v = got.iter().find(|m| m["file"]["name"] == "voice.m4a").unwrap_or_else(|| panic!("voice missing: {got:?}"));
    assert_eq!((v["file"]["voice"].clone(), v["file"]["duration"].clone(), v["file"]["wave"].clone()), (json!(true), json!(7_300), json!(wave64)));
    assert!(v["file"]["transcript"].is_null());
    let c = got.iter().find(|m| m["file"]["name"] == "circle.mp4").unwrap();
    assert_eq!((c["file"]["circle"].clone(), c["file"]["video"].clone(), c["file"]["thumb"].clone()), (json!(true), json!(false), json!("AAAA")));
    let chats = bob.call("list_conversations", json!({}));
    assert!(chats.as_array().unwrap().iter().any(|x| x["id"] == cid && x["last_preview"] == "📹 Видеосообщение"), "{chats:?}");

    // The recognized text stays on the device that made it.
    let vid = v["id"].as_str().unwrap().to_string();
    bob.call("set_transcript", json!({"message_id": vid, "text": "  привет, как дела  "}));
    let after = bob.messages(&cid);
    assert_eq!(after.iter().find(|m| m["id"] == vid.as_str()).unwrap()["file"]["transcript"], "привет, как дела");
    alice.sync();
    let theirs = alice.messages(&cid);
    assert!(theirs.iter().find(|m| m["id"] == vid.as_str()).unwrap()["file"]["transcript"].is_null());
    // Only voice messages and circles can have one; clearing removes it.
    let plain = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "audio/mp4", "name": "song.m4a"}));
    assert!(alice.try_call("set_transcript", json!({"message_id": plain["id"], "text": "x"})).is_err());
    bob.call("clear_transcript", json!({"message_id": vid}));
    assert!(bob.messages(&cid).iter().find(|m| m["id"] == vid.as_str()).unwrap()["file"]["transcript"].is_null());

    let dl = bob.call("download_file", json!({"message_id": vid}));
    assert_eq!(std::fs::read(dl["path"].as_str().unwrap()).unwrap(), data);
}

#[test]
fn pinned_messages_and_saved_chat() {
    let Some(e) = env() else { return };
    let (an, bn) = (uname("pa"), uname("pb"));
    let (alice, _) = register(&e, &an);
    let (bob, _) = register(&e, &bn);
    let alice2 = Client::new();
    alice2.call("login", json!({"server": e.server, "username": an, "password": "correct horse battery", "device_name": "phone", "platform": "android"}));
    alice.sync();
    alice2.sync();
    let b = alice.call("resolve_contact", json!({"username": bn}))["user_id"].as_str().unwrap().to_string();
    let cid = alice.call("open_direct", json!({"user_id": b}))["id"].as_str().unwrap().to_string();
    bob.call("resolve_contact", json!({"username": an}));
    bob.call("open_direct", json!({"user_id": uid(&alice)}));

    // Direct chat: either side pins; several pins, newest first, and unpinning one keeps the other.
    let m1 = alice.call("send_text", json!({"conversation_id": cid, "text": "первое"}))["id"].as_str().unwrap().to_string();
    let m2 = alice.call("send_text", json!({"conversation_id": cid, "text": "второе"}))["id"].as_str().unwrap().to_string();
    alice.sync();
    bob.sync();
    alice2.sync();
    bob.call("pin_message", json!({"message_id": m1, "on": true}));
    std::thread::sleep(std::time::Duration::from_millis(5));
    alice.call("pin_message", json!({"message_id": m2, "on": true}));
    bob.sync();
    alice.sync();
    bob.sync();
    alice.sync();
    alice2.sync();
    for c in [&alice, &bob, &alice2] {
        let pins = c.call("list_pins", json!({"conversation_id": cid}));
        let ids: Vec<&str> = pins.as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![m2.as_str(), m1.as_str()], "{pins}");
        assert_eq!(c.call("get_conversation", json!({"conversation_id": cid}))["pin_count"], 2);
    }
    alice.call("pin_message", json!({"message_id": m2, "on": false}));
    alice.sync();
    bob.sync();
    let left = bob.call("list_pins", json!({"conversation_id": cid}));
    assert_eq!(left.as_array().unwrap().len(), 1);
    assert_eq!(left[0]["id"], m1.as_str());
    assert_eq!(left[0]["pinned"], true);

    // Group: members cannot pin; an admin's pin reaches everyone.
    let gid = alice.call("create_group", json!({"title": "Закрепы", "member_ids": [b]}))["id"].as_str().unwrap().to_string();
    let gm = alice.call("send_text", json!({"conversation_id": gid, "text": "правила"}))["id"].as_str().unwrap().to_string();
    alice.sync();
    bob.sync();
    assert!(bob.try_call("pin_message", json!({"message_id": gm, "on": true})).is_err());
    alice.call("pin_message", json!({"message_id": gm, "on": true}));
    alice.sync();
    bob.sync();
    assert_eq!(bob.call("list_pins", json!({"conversation_id": gid}))[0]["id"], gm.as_str());

    // Saved messages: created once, shared with the other device, takes copies of messages.
    let saved = alice.call("open_saved", json!({}));
    let sid = saved["id"].as_str().unwrap().to_string();
    assert_eq!(saved["title"], "Избранное");
    assert_eq!(saved["saved"], true);
    assert_eq!(alice.call("open_saved", json!({}))["id"], sid.as_str());
    alice.call("save_message", json!({"message_id": gm}));
    alice.call("send_text", json!({"conversation_id": sid, "text": "заметка"}));
    alice.sync();
    alice2.sync();
    alice2.sync();
    let on2 = alice2.call("get_conversation", json!({"conversation_id": sid}));
    assert_eq!(on2["saved"], true, "{on2}");
    assert_eq!(on2["title"], "Избранное");
    assert_eq!(alice2.call("open_saved", json!({}))["id"], sid.as_str());
    assert_eq!(alice2.texts(&sid), vec!["правила", "заметка"]);
    assert_eq!(alice.messages(&sid)[0]["fwd"]["name"].as_str().is_some(), true);
    // Nobody else sees it.
    bob.sync();
    assert!(bob.try_call("get_conversation", json!({"conversation_id": sid})).is_err());
}

#[test]
fn reactions_bio_presence_typing_qr_archive_pins_lock() {
    let Some(e) = env() else { return };
    if std::env::var("NEOCHAT_E2E_LIVE").is_err() {
        return;
    }
    let (alice, _) = register(&e, &uname("alice"));
    let (bob, _) = register(&e, &uname("bob"));
    // Adding by QR verifies the key.
    let qr = bob.call("my_qr", json!({}));
    assert!(qr["qr_rows"].as_array().unwrap().len() > 20);
    let b = alice.call("add_contact_qr", json!({"link": qr["link"]}));
    assert_eq!(b["verified"], true);
    let bad = qr["link"].as_str().unwrap().replace("?k=", "?k=x");
    assert!(alice.try_call("add_contact_qr", json!({"link": bad})).is_err());

    let avatar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/avatar.jpg");
    bob.call("set_profile", json!({"bio": "Люблю чай"}));
    bob.call("set_avatar", json!({"path": avatar}));
    let photo = bob.call("status", json!({}))["avatar_path"].as_str().unwrap().to_string();
    assert_clean_jpeg(&photo);
    assert!(bob.try_call("set_profile", json!({"bio": "я".repeat(101)})).is_err());
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    alice.call("send_text", json!({"conversation_id": cid, "text": "👍"}));
    let wait = |c: &Client, f: &dyn Fn(&Client) -> bool| {
        let t = std::time::Instant::now();
        while !f(c) {
            assert!(t.elapsed().as_secs() < 20, "не дождались");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    wait(&bob, &|c| c.messages(&cid).len() == 1);
    let m = bob.messages(&cid)[0].clone();
    assert_eq!(m["emoji_only"], 1);
    bob.call("react", json!({"message_id": m["id"], "emoji": "🔥"}));
    wait(&alice, &|c| c.messages(&cid)[0]["reactions"][0]["emoji"] == "🔥");
    assert!(bob.try_call("react", json!({"message_id": m["id"], "emoji": "ab"})).is_err());

    alice.sync();
    let info = alice.call("contact_info", json!({"user_id": b["user_id"]}));
    assert_eq!(info["bio"], "Люблю чай");
    assert_clean_jpeg(info["avatar_path"].as_str().unwrap());
    assert_eq!(alice.call("get_conversation", json!({"conversation_id": cid}))["avatar_path"], info["avatar_path"]);
    bob.call("set_avatar", json!({"path": ""}));
    alice.sync();
    assert_eq!(alice.call("contact_info", json!({"user_id": b["user_id"]}))["avatar_path"], "");
    let p = alice.call("presence", json!({"user_ids": [b["user_id"]], "tz_offset": 180}));
    let st = p[b["user_id"].as_str().unwrap()]["status"].as_str().unwrap().to_string();
    assert!(st == "online" || st == "exact", "{st}");
    // Hiding the time hides it both ways.
    bob.call("set_last_seen_visible", json!({"visible": false}));
    let p = alice.call("presence", json!({"user_ids": [b["user_id"]]}));
    assert_eq!(p[b["user_id"].as_str().unwrap()]["status"], "recently");
    bob.call("set_last_seen_visible", json!({"visible": true}));

    bob.call("send_typing", json!({"conversation_id": cid}));
    let t = std::time::Instant::now();
    while !alice.events.lock().unwrap().iter().any(|v| v["type"] == "typing" && v["conversation_id"] == cid.as_str()) {
        assert!(t.elapsed().as_secs() < 10, "нет typing");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    alice.call("set_pinned", json!({"conversation_id": cid, "pinned": true}));
    assert_eq!(alice.call("list_conversations", json!({}))[0]["pinned"], true);
    alice.call("set_archived", json!({"conversation_id": cid, "archived": true}));
    assert!(alice.call("list_conversations", json!({})).as_array().unwrap().iter().all(|c| c["id"] != cid.as_str()));
    assert_eq!(alice.call("list_conversations", json!({"archived": true}))[0]["pinned"], false);

    // Clear is local; hide survives a sync and a new message returns the chat.
    alice.call("clear_conversation", json!({"conversation_id": cid}));
    assert!(alice.messages(&cid).is_empty());
    assert!(!bob.messages(&cid).is_empty());
    alice.sync();
    assert!(alice.messages(&cid).is_empty());
    alice.call("clear_conversation", json!({"conversation_id": cid, "hide": true}));
    assert!(!alice.call("list_conversations", json!({"archived": true})).as_array().unwrap().iter().any(|c| c["id"] == cid));
    bob.call("send_text", json!({"conversation_id": cid, "text": "После очистки"}));
    wait(&alice, &|c| !c.messages(&cid).is_empty());
    assert!(alice.call("list_conversations", json!({"archived": true})).as_array().unwrap().iter().any(|c| c["id"] == cid));

    alice.call("lock_set", json!({"passcode": "1234"}));
    assert_eq!(alice.call("lock_check", json!({"passcode": "1234"}))["ok"], true);
    assert_eq!(alice.call("lock_check", json!({"passcode": "0000"}))["ok"], false);
    assert_eq!(alice.call("lock_status", json!({}))["enabled"], true);
}

/// Syncs until a call event matching `f` appears after `from`; returns it.
fn call_event(c: &Client, from: usize, f: &dyn Fn(&Value) -> bool) -> Value {
    let t = std::time::Instant::now();
    loop {
        if let Some(v) = c.events.lock().unwrap()[from..].iter().find(|v| (v["type"] == "call" || v["type"] == "call_media") && f(v)) {
            return v.clone();
        }
        assert!(t.elapsed().as_secs() < 20, "нет события звонка: {:?}", &c.events.lock().unwrap()[from..]);
        c.sync();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn mark(c: &Client) -> usize {
    c.events.lock().unwrap().len()
}

fn call_logs(c: &Client, conv: &str) -> Vec<String> {
    c.messages(conv).iter().filter(|m| m["kind"] == "call").map(|m| m["text"].as_str().unwrap().to_string()).collect()
}

#[test]
fn calls_ring_answer_hangup_busy_and_log() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let cname = uname("carol");
    let (carol, _) = register(&e, &cname);
    let b = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    alice.call("send_text", json!({"conversation_id": cid, "text": "звоню"}));
    alice.sync();
    bob.sync();

    // Calls are one-to-one only.
    let g = alice.call("create_group", json!({"title": "Группа", "member_ids": [b["user_id"]]}));
    assert!(alice.try_call("call_start", json!({"conversation_id": g["id"]})).is_err());

    // Ring, answer, connect, camera off, hang up.
    let start = alice.call("call_start", json!({"conversation_id": cid, "video": true}));
    let id = start["call"]["call_id"].as_str().unwrap().to_string();
    assert!(start["ice_servers"].is_array());
    assert!(alice.try_call("call_start", json!({"conversation_id": cid})).is_err(), "второй звонок при активном");
    let (a0, b0) = (mark(&alice), mark(&bob));
    alice.call("call_offer", json!({"call_id": id, "sdp": "v=0 offer"}));
    alice.sync();
    let inc = call_event(&bob, b0, &|v| v["state"] == "incoming");
    assert_eq!((inc["call_id"].as_str().unwrap(), inc["video"].as_bool().unwrap(), inc["outgoing"].as_bool().unwrap()), (id.as_str(), true, false));
    assert_eq!(bob.call("call_current", json!({}))["state"], "incoming");
    let acc = bob.call("call_accept", json!({"call_id": id}));
    assert_eq!(acc["sdp"], "v=0 offer");
    bob.call("call_answer", json!({"call_id": id, "sdp": "v=0 answer"}));
    bob.sync();
    let ans = call_event(&alice, a0, &|v| v["state"] == "answered");
    assert_eq!(ans["sdp"], "v=0 answer");
    alice.call("call_connected", json!({"call_id": id}));
    bob.call("call_connected", json!({"call_id": id}));
    let b1 = mark(&bob);
    alice.call("call_media", json!({"call_id": id, "video": false}));
    alice.sync();
    assert_eq!(call_event(&bob, b1, &|v| v["type"] == "call_media")["video"], false);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let a1 = mark(&alice);
    bob.call("call_hangup", json!({"call_id": id}));
    bob.sync();
    assert_eq!(call_event(&alice, a1, &|v| v["state"] == "ended")["reason"], "hangup");
    assert_eq!(alice.call("call_current", json!({})), Value::Null);
    assert!(call_logs(&alice, &cid)[0].starts_with("Исходящий видеозвонок · 0:0"), "{:?}", call_logs(&alice, &cid));
    assert!(call_logs(&bob, &cid)[0].starts_with("Входящий видеозвонок · 0:0"), "{:?}", call_logs(&bob, &cid));

    // Decline.
    let id2 = alice.call("call_start", json!({"conversation_id": cid}))["call"]["call_id"].as_str().unwrap().to_string();
    let (a2, b2) = (mark(&alice), mark(&bob));
    alice.call("call_offer", json!({"call_id": id2, "sdp": "v=0"}));
    alice.sync();
    call_event(&bob, b2, &|v| v["state"] == "incoming");
    bob.call("call_hangup", json!({"call_id": id2}));
    bob.sync();
    assert_eq!(call_event(&alice, a2, &|v| v["state"] == "ended")["reason"], "declined");
    assert_eq!(call_logs(&alice, &cid)[1], "Отклонённый звонок");

    // Busy: Carol calls Bob while Alice's call rings there.
    let c = carol.call("resolve_contact", json!({"username": bname}));
    let ccid = carol.call("open_direct", json!({"user_id": c["user_id"]}))["id"].as_str().unwrap().to_string();
    carol.call("send_text", json!({"conversation_id": ccid, "text": "привет"}));
    carol.sync();
    bob.sync();
    let id3 = alice.call("call_start", json!({"conversation_id": cid}))["call"]["call_id"].as_str().unwrap().to_string();
    let b3 = mark(&bob);
    alice.call("call_offer", json!({"call_id": id3, "sdp": "v=0"}));
    alice.sync();
    call_event(&bob, b3, &|v| v["state"] == "incoming");
    let idc = carol.call("call_start", json!({"conversation_id": ccid}))["call"]["call_id"].as_str().unwrap().to_string();
    let c0 = mark(&carol);
    carol.call("call_offer", json!({"call_id": idc, "sdp": "v=0"}));
    carol.sync();
    bob.sync();
    bob.sync();
    assert_eq!(call_event(&carol, c0, &|v| v["state"] == "ended")["reason"], "busy");
    assert_eq!(call_logs(&carol, &ccid), vec!["Абонент занят"]);
    assert_eq!(call_logs(&bob, &ccid), vec!["Пропущенный звонок"]);
    assert_eq!(bob.call("call_current", json!({}))["call_id"], id3.as_str(), "звонок Алисы продолжает звонить");

    // Cancelled before Bob synced: no ring, only a missed call with a notification.
    let a4 = mark(&alice);
    alice.call("call_hangup", json!({"call_id": id3}));
    alice.sync();
    call_event(&alice, a4, &|v| v["state"] == "ended" && v["reason"] == "cancelled");
    bob.sync();
    assert_eq!(bob.call("call_current", json!({})), Value::Null);
    let id5 = alice.call("call_start", json!({"conversation_id": cid}))["call"]["call_id"].as_str().unwrap().to_string();
    alice.call("call_offer", json!({"call_id": id5, "sdp": "v=0"}));
    alice.call("call_hangup", json!({"call_id": id5}));
    alice.sync();
    let b5 = mark(&bob);
    let unread = bob.call("get_conversation", json!({"conversation_id": cid}))["unread"].as_i64().unwrap();
    bob.sync();
    assert!(!bob.events.lock().unwrap()[b5..].iter().any(|v| v["type"] == "call" && v["state"] == "incoming"), "отменённый звонок не должен звонить");
    assert!(bob.events.lock().unwrap()[b5..].iter().any(|v| v["type"] == "notify" && v["text"] == "Пропущенный звонок"));
    assert_eq!(bob.call("get_conversation", json!({"conversation_id": cid}))["unread"].as_i64().unwrap(), unread + 1);
    assert_eq!(call_logs(&bob, &cid).last().unwrap(), "Пропущенный звонок");
    assert!(bob.call("list_conversations", json!({}))[0]["last_preview"].as_str().unwrap().starts_with("📞"));
    let recent = bob.call("list_calls", json!({}));
    assert_eq!(recent[0]["text"], "Пропущенный звонок");
    assert_eq!(recent[0]["missed"], true);
    assert_eq!(recent[0]["conversation_id"], cid.as_str());
    assert_eq!(recent.as_array().unwrap().len(), call_logs(&bob, &cid).len() + call_logs(&bob, &ccid).len());
}

#[test]
fn call_answered_on_one_device_stops_the_other() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let bob2 = Client::new();
    bob2.call("login", json!({"server": e.server, "username": bname, "password": "correct horse battery", "device_name": "phone", "platform": "android"}));
    bob.sync();
    let b = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": b["user_id"]}))["id"].as_str().unwrap().to_string();
    alice.call("send_text", json!({"conversation_id": cid, "text": "привет"}));
    alice.sync();
    bob.sync();
    bob2.sync();

    let id = alice.call("call_start", json!({"conversation_id": cid}))["call"]["call_id"].as_str().unwrap().to_string();
    let (a0, b0, c0) = (mark(&alice), mark(&bob), mark(&bob2));
    alice.call("call_offer", json!({"call_id": id, "sdp": "v=0"}));
    alice.sync();
    call_event(&bob, b0, &|v| v["state"] == "incoming");
    call_event(&bob2, c0, &|v| v["state"] == "incoming");
    bob2.call("call_accept", json!({"call_id": id}));
    bob2.call("call_answer", json!({"call_id": id, "sdp": "v=0 phone"}));
    bob2.sync();
    assert_eq!(call_event(&bob, b0, &|v| v["state"] == "ended")["reason"], "answered_elsewhere");
    assert_eq!(call_event(&alice, a0, &|v| v["state"] == "answered")["sdp"], "v=0 phone");
    // The desktop that did not answer writes no missed call.
    assert!(call_logs(&bob, &cid).is_empty());

    // The hangup reaches the device that answered.
    let a1 = mark(&alice);
    alice.call("call_connected", json!({"call_id": id}));
    alice.call("call_hangup", json!({"call_id": id}));
    alice.sync();
    let c1 = mark(&bob2);
    call_event(&bob2, c1, &|v| v["state"] == "ended" && v["reason"] == "hangup");
    assert!(call_event(&alice, a1, &|v| v["state"] == "ended")["reason"] == "hangup");
    assert_eq!(call_logs(&bob2, &cid), vec!["Входящий звонок"]);
}

#[test]
fn stories_reach_only_the_selected_accounts_and_stay_out_of_chat() {
    let Some(e) = env() else { return };
    let (alice, _) = register(&e, &uname("alice"));
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let cname = uname("carol");
    let (carol, _) = register(&e, &cname);
    alice.call("resolve_contact", json!({"username": bname}));
    let dm = alice.call("open_direct", json!({"user_id": uid(&bob)}))["id"].as_str().unwrap().to_owned();
    alice.call("resolve_contact", json!({"username": cname}));
    alice.call("open_direct", json!({"user_id": uid(&carol)}));
    let path = alice.dir.join("fixture.jpg");
    let payload = b"fixture photo bytes";
    std::fs::write(&path, payload).unwrap();
    let style = json!({"text": "Привет", "text_y": 400, "lines": [[[10,20],[23,42]]],
        "text_color": 0xffbb66, "text_align": 1, "text_font": 2, "text_background": 1,
        "brushes": [{"color": 0xeeeeff, "kind": 2}],
        "stickers": [{"emoji":"✨","x":500,"y":300}]});
    let request = json!({"conversation_ids": [dm, dm], "hours": 6, "style": style,
        "caption": "Подпись", "path": path.to_string_lossy(), "name": "fixture.jpg", "mime": "image/jpeg"});
    let id = alice.call("publish_story", request.clone())["id"].as_str().unwrap().to_owned();
    let mut invalid = request;
    invalid["hours"] = json!(7);
    assert!(alice.try_call("publish_story", invalid).is_err());
    alice.sync();
    bob.sync();
    carol.sync();
    let incoming = bob.call("list_stories", json!({}));
    assert_eq!(incoming.as_array().unwrap().len(), 1);
    assert_eq!(incoming[0]["id"], id);
    assert_eq!(incoming[0]["caption"], "Подпись");
    assert_eq!(incoming[0]["style"]["text_y"], 400);
    assert_eq!(incoming[0]["style"]["text_color"], 0xffbb66);
    assert_eq!(incoming[0]["style"]["text_align"], 1);
    assert_eq!(incoming[0]["style"]["text_font"], 2);
    assert_eq!(incoming[0]["style"]["text_background"], 1);
    assert_eq!(incoming[0]["style"]["brushes"][0]["kind"], 2);
    assert_eq!(incoming[0]["style"]["stickers"][0]["emoji"], "✨");
    assert!(bob.messages(&dm).is_empty());
    assert!(carol.call("list_stories", json!({})).as_array().unwrap().is_empty());
    assert!(carol.try_call("open_story", json!({"story_id": id})).is_err());
    for client in [&alice, &bob] {
        let opened = client.call("open_story", json!({"story_id": id}));
        assert_eq!(std::fs::read(opened["path"].as_str().unwrap()).unwrap(), payload);
    }
}

#[test]
fn own_devices_share_contacts_pins_settings_and_avatar() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let (carol, _) = register(&e, &uname("carol"));
    let alice2 = Client::new();
    alice2.call(
        "login",
        json!({"server": e.server, "username": aname, "password": "correct horse battery", "device_name": "phone", "platform": "android"}),
    );
    alice.sync();
    alice2.sync();
    let contact = |c: &Client, id: &str| c.call("list_contacts", json!({})).as_array().unwrap().iter().find(|x| x["user_id"] == id).cloned();

    // A contact added and named on one device appears with that name on the other.
    let b = alice.call("resolve_contact", json!({"username": bname, "first_name": "Борис", "last_name": "Тестов"}));
    let bid = b["user_id"].as_str().unwrap().to_string();
    let cid = alice.call("open_direct", json!({"user_id": bid}))["id"].as_str().unwrap().to_string();
    alice.call("verify_contact", json!({"user_id": bid}));
    alice.call("set_pinned", json!({"conversation_id": cid, "pinned": true}));
    let qr_style = json!({
        "pattern": "mosaic", "ink": "custom", "colors": [0x356abc, 0xece0fb], "avatar": true, "emoji": ["🌙", "✨"],
    });
    alice.call("set_settings", json!({"quick_reaction": "🔥", "read_receipts": false, "qr_style": qr_style}));
    alice.sync();
    alice2.sync();
    let on2 = contact(&alice2, &bid).expect("contact synced");
    assert_eq!(on2["display_name"], "Борис Тестов");
    assert_eq!(on2["verified"], true);
    let settings = alice2.call("get_settings", json!({}));
    assert_eq!(settings["quick_reaction"], "🔥");
    assert_eq!(settings["read_receipts"], false);
    assert_eq!(settings["qr_style"], qr_style);
    assert!(bob.call("get_settings", json!({}))["qr_style"].is_null());
    let mut invalid_qr_style = qr_style.clone();
    invalid_qr_style["emoji"] = json!(["not an emoji"]);
    assert!(alice2.try_call("set_settings", json!({"qr_style": invalid_qr_style})).is_err());
    assert_eq!(alice2.call("get_settings", json!({}))["qr_style"], qr_style);
    let next_qr_style = json!({"pattern": "dots", "ink": "forest", "avatar": false, "emoji": []});
    alice2.call("set_settings", json!({"qr_style": next_qr_style}));
    alice2.sync();
    alice.sync();
    assert_eq!(alice.call("get_settings", json!({}))["qr_style"], next_qr_style);

    // The chat reaches the second device later; the pin made earlier applies to it.
    bob.call("resolve_contact", json!({"username": aname}));
    bob.call("open_direct", json!({"user_id": uid(&alice)}));
    bob.call("send_text", json!({"conversation_id": cid, "text": "привет"}));
    bob.sync();
    alice2.sync();
    alice2.sync();
    assert_eq!(alice2.call("get_conversation", json!({"conversation_id": cid}))["pinned"], true);

    // The contact's own key reached the second device: messages still flow.
    alice2.call("send_text", json!({"conversation_id": cid, "text": "со второго"}));
    alice2.sync();
    bob.sync();
    assert!(bob.texts(&cid).contains(&"со второго".to_string()));

    // Renames, unpinning, archiving and removal travel back.
    alice2.call("update_contact", json!({"user_id": bid, "first_name": "Боб", "last_name": ""}));
    alice2.call("set_pinned", json!({"conversation_id": cid, "pinned": false}));
    alice2.call("set_archived", json!({"conversation_id": cid, "archived": true}));
    alice2.sync();
    alice.sync();
    assert_eq!(contact(&alice, &bid).unwrap()["display_name"], "Боб");
    let conv = alice.call("get_conversation", json!({"conversation_id": cid}));
    assert_eq!(conv["pinned"], false);
    assert_eq!(conv["in_archive"], true);

    // Changes made on both devices before either syncs are merged, not lost.
    let c = carol.call("status", json!({}))["username"].as_str().unwrap().to_string();
    alice.call("resolve_contact", json!({"username": c}));
    alice2.call("delete_contact", json!({"user_id": bid}));
    alice.sync();
    alice2.sync();
    alice.sync();
    let cid_carol = uid(&carol);
    assert!(contact(&alice2, &cid_carol).is_some());
    assert!(contact(&alice, &bid).is_none());

    // A new profile photo on one device is cached on the other.
    let avatar = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/avatar.jpg");
    alice.call("set_avatar", json!({"path": avatar}));
    alice2.sync();
    let photo = alice2.call("status", json!({}))["avatar_path"].as_str().unwrap().to_string();
    assert_clean_jpeg(&photo);

    // Release notes: skipped on a fresh sign-in, shown once after an update.
    let notes = |c: &Client| c.call("whats_new", json!({"version": "0.6.3", "platform": "ios"}));
    assert_eq!(notes(&alice)["show"], false);
    alice.call("whats_new_seen", json!({"version": "0.6.2"}));
    let w = notes(&alice);
    assert_eq!(w["show"], true);
    let items: Vec<&str> = w["items"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(items.iter().any(|t| t.contains("Смахните сообщение влево")));
    assert!(!items.iter().any(|t| t.contains("NeoChat на связи")));
    alice.call("whats_new_seen", json!({"version": "0.6.3"}));
    assert_eq!(notes(&alice)["show"], false);
}

#[test]
fn spoilers_and_one_time_media() {
    let Some(e) = env() else { return };
    let aname = uname("alice");
    let (alice, _) = register(&e, &aname);
    let bname = uname("bob");
    let (bob, _) = register(&e, &bname);
    let contact = alice.call("resolve_contact", json!({"username": bname}));
    let cid = alice.call("open_direct", json!({"user_id": contact["user_id"]}))["id"].as_str().unwrap().to_string();
    bob.call("resolve_contact", json!({"username": aname}));
    bob.call("open_direct", json!({"user_id": uid(&alice)}));

    let src = std::env::temp_dir().join(format!("nc-e2e-{}.jpg", uuid::Uuid::new_v4()));
    let data: Vec<u8> = (0..90_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();

    // A spoiler keeps its poster: the picture is there, only blurred until it is opened.
    let hidden = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "image/jpeg", "name": "hidden.jpg", "thumb": "AAAA", "spoiler": true}));
    assert_eq!(hidden["file"]["spoiler"], true);
    assert_eq!(hidden["file"]["thumb"], "AAAA");
    // A view-once file never carries a poster, so nothing of it shows in the chat at all.
    let once = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "image/jpeg", "name": "once.jpg", "thumb": "AAAA", "once": true}));
    assert_eq!(once["file"]["once"], true);
    assert_eq!(once["file"]["image"], true);
    assert!(once["file"]["thumb"].is_null(), "{once:?}");
    // Neither flag sticks to a document.
    let doc = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "application/zip", "name": "p.zip", "thumb": "AAAA", "once": true, "spoiler": true}));
    assert_eq!(doc["file"]["once"], false);
    assert_eq!(doc["file"]["spoiler"], false);
    alice.sync();
    bob.sync();

    let find = |c: &Client, name: &str| c.messages(&cid).into_iter().find(|m| m["file"]["name"] == name).unwrap_or_else(|| panic!("{name} missing"));
    let has = |c: &Client, name: &str| c.messages(&cid).iter().any(|m| m["file"]["name"] == name);
    let (hm, om) = (find(&bob, "hidden.jpg"), find(&bob, "once.jpg"));
    assert_eq!(hm["file"]["spoiler"], true);
    assert_eq!(hm["file"]["thumb"].as_str(), Some("AAAA"));
    assert_eq!((om["file"]["once"].clone(), om["file"]["viewed"].clone(), om["file"]["shot"].clone()), (json!(true), json!(false), json!(false)));

    // Opening a spoiler is a mark of this device only: the sender keeps it blurred.
    bob.call("media_shown", json!({"message_id": hm["id"]}));
    assert_eq!(find(&bob, "hidden.jpg")["file"]["spoiler"], false);
    alice.sync();
    bob.sync();
    assert_eq!(find(&alice, "hidden.jpg")["file"]["spoiler"], true);
    // Explicit local reset remains supported; UI taps no longer use it to hide a photo.
    bob.call("media_shown", json!({"message_id": hm["id"], "on": false}));
    assert_eq!(find(&bob, "hidden.jpg")["file"]["spoiler"], true);
    bob.call("media_shown", json!({"message_id": hm["id"]}));
    assert_eq!(find(&bob, "hidden.jpg")["file"]["spoiler"], false);

    // Hidden text: the span is marked, and the chat list line shows blocks instead of the words.
    let secret = alice.call("send_text", json!({"conversation_id": cid, "text": "код ||1234|| дальше"}));
    assert_eq!(secret["spans"][1]["spoiler"], true);
    assert_eq!(secret["spans"][1]["text"], "1234");
    let line = alice.call("get_conversation", json!({"conversation_id": cid}))["last_preview"].as_str().unwrap().to_string();
    assert!(line.contains("███") && !line.contains("1234"), "{line}");

    // The view-once photo: readable while it is being looked at, gone as soon as it has been seen.
    let dl = bob.call("download_file", json!({"message_id": om["id"]}));
    assert_eq!(std::fs::read(dl["path"].as_str().unwrap()).unwrap(), data);
    bob.call("media_viewed", json!({"message_id": om["id"]}));
    assert!(!has(&bob, "once.jpg"), "the row must disappear after viewing");
    assert!(!std::path::Path::new(dl["path"].as_str().unwrap()).exists());
    assert!(bob.try_call("download_file", json!({"message_id": om["id"]})).is_err(), "seen once already");
    assert!(bob.try_call("export_file", json!({"message_id": om["id"], "dest": src.to_string_lossy()})).is_err(), "cannot be saved");
    assert!(bob.try_call("forward_message", json!({"message_id": om["id"], "conversation_id": cid})).is_err(), "cannot be forwarded");
    // Leaving the chat changes nothing further: the copies were destroyed with the view.
    // The spoiler closes again — it is open only while the reader stays in the chat.
    bob.call("burn_viewed", json!({"conversation_id": cid}));
    assert_eq!(find(&bob, "hidden.jpg")["file"]["spoiler"], true);

    // The author is told through the receipt and loses her own copies the same way. The
    // receipt leaves this device through its outbox, so bob syncs first.
    bob.sync();
    alice.sync();
    assert!(!has(&alice, "once.jpg"), "the author's row must disappear too");
    assert!(alice.try_call("download_file", json!({"message_id": om["id"]})).is_err());

    // A reported screenshot also consumes a one-time file.
    let shot = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(), "mime": "image/jpeg", "name": "shot.jpg", "once": true}));
    assert_eq!(shot["file"]["once"], true);
    alice.sync();
    bob.sync();
    let sm = find(&bob, "shot.jpg");
    bob.call("media_viewed", json!({"message_id": sm["id"], "screenshot": true}));
    bob.sync();
    alice.sync();
    bob.sync();
    assert!(!has(&bob, "shot.jpg"));
    assert!(!has(&alice, "shot.jpg"));

    let timed = alice.call("send_file", json!({"conversation_id": cid, "path": src.to_string_lossy(),
        "mime": "image/jpeg", "name": "timer.jpg", "thumb": "AAAA", "ttl_ms": 3000}));
    assert_eq!(timed["file"]["once"], false);
    assert_eq!(timed["file"]["ttl_ms"], 3000);
    assert_eq!(timed["file"]["image"], true);
    alice.sync();
    bob.sync();
    let timed = find(&bob, "timer.jpg");
    assert_eq!(timed["file"]["once"], false);
    assert_eq!(timed["file"]["ttl_ms"], 3000);
    let args = json!({"message_id": timed["id"]});
    let opened = bob.call("download_file", args.clone());
    let deadline = bob.call("media_timer_start", args.clone())["expires_at"].as_i64().unwrap();
    assert!(bob.try_call("media_viewed", args.clone()).is_err());
    bob.call("burn_viewed", json!({"conversation_id": cid}));
    bob.call("download_file", args.clone());
    assert_eq!(bob.call("media_timer_start", args.clone())["expires_at"], deadline);
    assert!(has(&bob, "timer.jpg"));
    let wait = (deadline - std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64).max(0);
    std::thread::sleep(std::time::Duration::from_millis(wait as u64 + 50));
    bob.sync();
    assert!(!has(&bob, "timer.jpg"), "the row must disappear at its deadline");
    assert!(!std::path::Path::new(opened["path"].as_str().unwrap()).exists());
    assert!(bob.try_call("download_file", args).is_err());
    alice.sync();
    assert!(!has(&alice, "timer.jpg"), "the expiry receipt removes the author’s row");

    let _ = std::fs::remove_file(&src);
}

#[test]
fn neoremote_signal_reaches_only_target_own_device() {
    let Some(e) = env() else { return };
    let username = uname("remote_owner");
    let (owner, _) = register(&e, &username);
    let (stranger, _) = register(&e, &uname("remote_outsider"));
    let target = Client::new();
    let extra = Client::new();
    for (device, name) in [(&target, "remote target"), (&extra, "remote bystander")] {
        device.call(
            "login",
            json!({"server": e.server, "username": username, "password": "correct horse battery",
                "device_name": name, "platform": "android"}),
        );
    }
    owner.sync();
    let saved = owner.call("open_saved", json!({}));
    let cid = saved["id"].as_str().unwrap();
    owner.sync();
    target.sync();
    extra.sync();
    let device_id = |client: &Client| client.core.as_ref().unwrap().inner.me().unwrap().1;
    let id = uuid::Uuid::new_v4().to_string();
    let request = |target_id: String| json!({"conversation_id": cid, "signal": {
        "op": "offer", "id": id, "target_device_id": target_id,
        "sdp": "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n"
    }});
    assert!(owner.try_call("remote_signal", request(device_id(&owner))).is_err());
    assert!(owner.try_call("remote_signal", request(device_id(&stranger))).is_err());
    owner.call("remote_signal", request(device_id(&target)));
    owner.sync();
    target.sync();
    extra.sync();
    let count = |client: &Client| client.events.lock().unwrap().iter()
        .filter(|ev| ev["type"] == "remote_signal" && ev["signal"]["id"] == id).count();
    assert_eq!(count(&target), 1);
    assert_eq!(count(&extra), 0);
    assert_eq!(count(&owner), 0);
    assert!(target.messages(cid).is_empty());
    assert!(extra.messages(cid).is_empty());
    assert!(owner.messages(cid).is_empty());
    // Re-fetching and processing duplicate sync pages does not re-open the local prompt.
    target.core.as_ref().unwrap().inner.db().conn.execute("DELETE FROM kv WHERE k='cursor'", []).unwrap();
    target.sync();
    assert_eq!(count(&target), 1);
}

#[test]
fn p2p_signal_and_stage_require_the_exact_accepting_device() {
    let Some(e) = env() else { return };
    let (a, _) = register(&e, &uname("p2p_a"));
    let bname = uname("p2p_b");
    let (b, _) = register(&e, &bname);
    let b2 = Client::new();
    b2.call("login", json!({"server":e.server,"username":bname,"password":"correct horse battery",
        "device_name":"second","platform":"android"}));
    a.call("resolve_contact", json!({"username":bname}));
    let cid = a.call("open_direct", json!({"user_id":uid(&b)}))["id"].as_str().unwrap().to_string();
    a.sync(); b.sync(); b2.sync();
    let dev = b.core.as_ref().unwrap().inner.me().unwrap().1;
    let devices = a.call("p2p_devices", json!({"conversation_id":cid}));
    assert!(devices.as_array().unwrap().iter().any(|d| d["device_id"] == dev));
    let input = a.dir.join("p2p-fixture.bin");
    let plaintext = (0..210_000).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    std::fs::write(&input, &plaintext).unwrap();
    let prepare = a.call("p2p_prepare", json!({"conversation_id":cid,"device_id":dev,"path":input,"name":"fixture.bin"}));
    let id = prepare["id"].as_str().unwrap();
    assert!(prepare.get("ciphertext_path").is_none());
    let signal = |c: &Client, op: &str| c.events.lock().unwrap().iter()
        .find(|ev| ev["type"] == "p2p_signal" && ev["id"] == id && ev["op"] == op).cloned();
    let sdp = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
    a.call("p2p_offer", json!({"id":id,"sdp":sdp}));
    a.sync(); b.sync(); b2.sync();
    let offer = signal(&b, "offer").expect("encrypted offer reaches target");
    assert_eq!(offer["name"], "fixture.bin");
    assert!(offer.get("file").is_none() && offer.get("key").is_none());
    assert!(signal(&b2, "offer").is_none());
    assert!(b2.try_call("p2p_accept", json!({"id":id})).is_err());
    assert!(b.try_call("p2p_answer", json!({"id":id,"sdp":sdp})).is_err());
    assert!(signal(&a, "answer").is_none());
    let receive = b.call("p2p_accept", json!({"id":id}));
    b.call("p2p_answer", json!({"id":id,"sdp":sdp}));
    b.sync(); a.sync();
    let send = signal(&a, "answer").expect("encrypted acceptance reaches sender");
    let source = send["ciphertext_path"].as_str().unwrap();
    let destination = receive["ciphertext_path"].as_str().unwrap();
    // Bypass only SCTP here: Java channel framing has its own test;
    // authorization, Signal envelopes, and file authentication are real.
    assert_ne!(std::fs::read(source).unwrap(), plaintext);
    std::fs::copy(source, destination).unwrap();
    let file = b.call("p2p_finish", json!({"id":id}));
    let verified = file["path"].as_str().unwrap();
    assert_eq!(std::fs::read(verified).unwrap(), plaintext);
    b.sync(); a.sync();
    assert!(signal(&a, "verified").is_some());
    b.call("p2p_close", json!({"id":id}));
    a.call("p2p_close", json!({"id":id}));
    assert!(!std::path::Path::new(source).exists());
    assert!(!std::path::Path::new(destination).exists());
    assert!(!std::path::Path::new(verified).exists());
    assert!(a.messages(&cid).is_empty() && b.messages(&cid).is_empty() && b2.messages(&cid).is_empty());
}
