package app

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"crypto/sha256"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"
)

func TestClientIPLoopbackEnforcement(t *testing.T) {
	cases := []struct {
		name       string
		remoteAddr string
		xRealIP    string
		want       string
	}{
		{"loopback ipv4 trusts X-Real-IP", "127.0.0.1:54321", "203.0.113.9", "203.0.113.9"},
		{"loopback ipv6 trusts X-Real-IP", "[::1]:54321", "2001:db8::5", "2001:db8::5"},
		{"mapped loopback trusts X-Real-IP", "[::ffff:127.0.0.1]:54321", "203.0.113.10", "203.0.113.10"},
		{"non-loopback ipv4 ignores X-Real-IP", "198.51.100.7:54321", "203.0.113.9", "198.51.100.7"},
		{"non-loopback ipv6 ignores X-Real-IP", "[2001:db8::1]:54321", "127.0.0.1", "2001:db8::1"},
		{"loopback ignores malformed X-Real-IP", "127.0.0.1:54321", "1.2.3.4, 5.6.7.8", "127.0.0.1"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			req := httptest.NewRequest("GET", "/health", nil)
			req.RemoteAddr = tc.remoteAddr
			if tc.xRealIP != "" {
				req.Header.Set("X-Real-IP", tc.xRealIP)
			}
			if got := clientIP(req); got != tc.want {
				t.Fatalf("clientIP() = %q, want %q", got, tc.want)
			}
		})
	}
}

func TestGlobalNosniffHeader(t *testing.T) {
	s := New(nil, Config{ArgonMemoryKiB: 1024, ArgonTime: 1}, slog.New(slog.NewTextHandler(io.Discard, nil)))
	t.Cleanup(s.Close)

	req := httptest.NewRequest("GET", "/health", nil)
	rec := httptest.NewRecorder()
	s.ServeHTTP(rec, req)
	if rec.Code != 200 || rec.Header().Get("X-Content-Type-Options") != "nosniff" {
		t.Fatalf("health response: code=%d nosniff=%q", rec.Code, rec.Header().Get("X-Content-Type-Options"))
	}
}

func TestRecoverPrepareBadSecretReturns400(t *testing.T) {
	s := New(nil, Config{ArgonMemoryKiB: 1024, ArgonTime: 1}, slog.New(slog.NewTextHandler(io.Discard, nil)))
	t.Cleanup(s.Close)

	body, _ := json.Marshal(map[string]any{"username": "alice", "recovery_secret": []byte{1, 2, 3}})
	req := httptest.NewRequest("POST", "/v1/accounts/recover/prepare", bytes.NewReader(body))
	rec := httptest.NewRecorder()
	s.ServeHTTP(rec, req)
	if rec.Code != 400 {
		t.Fatalf("status = %d, want 400", rec.Code)
	}
	var resp map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil || resp["code"] != "bad_request" {
		t.Fatalf("unexpected error payload: %s", rec.Body.String())
	}
}

func TestLimiterBoundedAndCleaned(t *testing.T) {
	l := newLimiter()
	defer l.close()

	for i := 0; i < maxLimiterKeys+100; i++ {
		l.allow("k-"+strconv.Itoa(i), 1, time.Minute)
	}
	l.mu.Lock()
	n := len(l.hits)
	l.mu.Unlock()
	if n > maxLimiterKeys {
		t.Fatalf("limiter grew past cap: %d > %d", n, maxLimiterKeys)
	}
}

func TestHubWSDeviceCapAndDisconnects(t *testing.T) {
	h := newHub()
	type tracked struct {
		c   *wsConn
		ctx context.Context
	}
	mk := func(user, dev, sess, fam string) tracked {
		ctx, cancel := context.WithCancel(context.Background())
		c := &wsConn{ch: make(chan []byte, 1), cancel: cancel, userID: user, deviceID: dev, sessionID: sess, family: fam}
		h.add(user, dev, c)
		return tracked{c: c, ctx: ctx}
	}

	var conns []tracked
	for i := 0; i < 6; i++ {
		conns = append(conns, mk("u1", "d1", "s1", "f1"))
	}
	if conns[0].ctx.Err() == nil || conns[1].ctx.Err() == nil {
		t.Fatal("oldest connections were not closed on overflow")
	}
	for i := 2; i < 6; i++ {
		if conns[i].ctx.Err() != nil {
			t.Fatalf("recent connection %d was unexpectedly closed", i)
		}
	}

	otherSess := mk("u1", "d2", "s2", "f1")
	otherFam := mk("u1", "d3", "s3", "f2")
	otherUser := mk("u2", "d4", "s4", "f3")

	h.disconnectSession("s1")
	if conns[2].ctx.Err() == nil || otherSess.ctx.Err() != nil {
		t.Fatal("disconnectSession targeted wrong connections")
	}

	h.disconnectFamily("f1")
	if otherSess.ctx.Err() == nil || otherFam.ctx.Err() != nil {
		t.Fatal("disconnectFamily targeted wrong connections")
	}

	h.disconnectUser("u1")
	if otherFam.ctx.Err() == nil || otherUser.ctx.Err() != nil {
		t.Fatal("disconnectUser targeted wrong connections")
	}

	h.closeAll()
	if otherUser.ctx.Err() == nil {
		t.Fatal("closeAll did not cancel remaining connections")
	}
}

func TestAttachmentBurnChannelAndBurnable(t *testing.T) {
	s, ts := testServer(t)
	alice := register(t, s, ts, "burn_alice")
	bob := register(t, s, ts, "burn_bob")
	alice.resolve(bob)

	// Validation: invalid size or hash -> 400; oversize -> 413.
	if st, body := alice.do("POST", "/v1/attachments", map[string]any{"size": 0, "sha256": rnd(32)}, nil); st != 400 || body["code"] != "bad_request" {
		t.Fatalf("zero size: %d %v", st, body)
	}
	if st, body := alice.do("POST", "/v1/attachments", map[string]any{"size": 100, "sha256": rnd(16)}, nil); st != 400 || body["code"] != "bad_request" {
		t.Fatalf("bad sha256: %d %v", st, body)
	}
	if st, body := alice.do("POST", "/v1/attachments", map[string]any{"size": maxCiphertextSize + 1, "sha256": rnd(32)}, nil); st != 413 || body["code"] != "too_large" {
		t.Fatalf("oversize: %d %v", st, body)
	}

	uploadAndSend := func(conv *conversationOut, burnable *bool) string {
		t.Helper()
		content := rnd(2048)
		sum := sha256.Sum256(content)
		req := map[string]any{"size": len(content), "sha256": sum[:]}
		if burnable != nil {
			req["burnable"] = *burnable
		}
		var res struct {
			AttachmentID string `json:"attachment_id"`
		}
		if st, m := alice.do("POST", "/v1/attachments", req, &res); st != 201 {
			t.Fatalf("reserve: %d %v", st, m)
		}
		putReq, _ := http.NewRequest("PUT", ts.URL+"/v1/attachments/"+res.AttachmentID+"/content", bytes.NewReader(content))
		putReq.Header.Set("Authorization", "Bearer "+alice.token)
		resp, err := http.DefaultClient.Do(putReq)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		if resp.StatusCode != 204 {
			t.Fatalf("upload: %d", resp.StatusCode)
		}
		recips := make([]map[string]any, 0, len(conv.Recipients))
		for _, r := range conv.Recipients {
			recips = append(recips, map[string]any{"target_device_id": r.DeviceID, "ciphertext": []byte{1, 2}})
		}
		if st, m := alice.do("POST", "/v1/conversations/"+conv.ID+"/messages", map[string]any{
			"version": 1, "client_message_id": newUUID(), "conversation_revision": conv.Revision,
			"recipient_set_revision": conv.RecipientSetRevision, "recipients": recips, "attachment_ids": []string{res.AttachmentID},
		}, nil); st != 200 {
			t.Fatalf("send: %d %v", st, m)
		}
		return res.AttachmentID
	}
	get := func(c *client, id string) int {
		req, _ := http.NewRequest("GET", ts.URL+"/v1/attachments/"+id+"/content", nil)
		req.Header.Set("Authorization", "Bearer "+c.token)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		return resp.StatusCode
	}
	burn := func(c *client, id string) int {
		req, _ := http.NewRequest("POST", ts.URL+"/v1/attachments/"+id+"/burn", nil)
		req.Header.Set("Authorization", "Bearer "+c.token)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		return resp.StatusCode
	}

	dm := direct(t, alice, bob)
	falseVal, trueVal := false, true

	// Non-burnable attachment in DM cannot be burned by recipient or owner.
	nonBurnID := uploadAndSend(dm, &falseVal)
	if st := get(bob, nonBurnID); st != 200 {
		t.Fatalf("download non-burnable: %d", st)
	}
	if st := burn(bob, nonBurnID); st != 403 {
		t.Fatalf("recipient burned non-burnable attachment: %d", st)
	}
	if st := burn(alice, nonBurnID); st != 403 {
		t.Fatalf("owner burned non-burnable attachment: %d", st)
	}
	if st := get(bob, nonBurnID); st != 200 {
		t.Fatalf("non-burnable object disappeared: %d", st)
	}

	// Burnable attachment in DM can be burned, keeping expires_at intact for daily quota.
	burnID := uploadAndSend(dm, &trueVal)
	if st := get(bob, burnID); st != 200 {
		t.Fatalf("download burnable: %d", st)
	}
	if st := burn(bob, burnID); st != 204 {
		t.Fatalf("burnable burn failed: %d", st)
	}
	if st := get(bob, burnID); st != 404 {
		t.Fatalf("burned attachment still downloadable: %d", st)
	}
	var expiresAt time.Time
	if err := s.db.QueryRow(context.Background(), `SELECT expires_at FROM attachments WHERE id=$1`, burnID).Scan(&expiresAt); err != nil {
		t.Fatal(err)
	}
	if !expiresAt.After(time.Now().Add(24 * time.Hour)) {
		t.Fatalf("burn mutated expires_at: %v", expiresAt)
	}

	// Channel attachments cannot be burned even if reserved burnable=true or NULL.
	chanID := newUUID()
	var ch conversationOut
	if st, m := alice.do("POST", "/v1/conversations/groups", map[string]any{
		"group_id": chanID, "kind": "channel", "members": []string{bob.userID},
		"state": signedState{Revision: "1", Blob: []byte("ch1"), Signature: rnd(64)},
	}, &ch); st != 201 {
		t.Fatalf("create channel: %d %v", st, m)
	}
	for _, bFlag := range []*bool{&trueVal, nil} {
		chAtt := uploadAndSend(&ch, bFlag)
		if st := get(bob, chAtt); st != 200 {
			t.Fatalf("channel download: %d", st)
		}
		if st := burn(bob, chAtt); st != 403 {
			t.Fatalf("subscriber burned channel attachment: %d", st)
		}
		if st := burn(alice, chAtt); st != 403 {
			t.Fatalf("owner burned channel attachment: %d", st)
		}
	}
}

func TestRestrictedControlAttachmentAndPushSuppression(t *testing.T) {
	s, ts := testServer(t)
	ctx := context.Background()
	alice := register(t, s, ts, "ctrl_alice")
	bob := register(t, s, ts, "ctrl_bob")
	carol := register(t, s, ts, "ctrl_carol")
	alice.resolve(bob)
	alice.resolve(carol)

	for _, c := range []*client{alice, bob, carol} {
		if st, _ := c.do("PUT", "/v1/devices/current/push", map[string]string{"provider": "fcm", "token": "tok-" + c.username}, nil); st != 204 {
			t.Fatalf("register push %s: %d", c.username, st)
		}
	}
	pushCount := func(deviceID string) int {
		var n int
		if err := s.db.QueryRow(ctx, `SELECT count(*) FROM push_jobs WHERE device_id=$1`, deviceID).Scan(&n); err != nil {
			t.Fatal(err)
		}
		return n
	}
	makeAttachment := func(c *client) string {
		data := rnd(128)
		sum := sha256.Sum256(data)
		var res struct {
			AttachmentID string `json:"attachment_id"`
		}
		if st, _ := c.do("POST", "/v1/attachments", map[string]any{"size": len(data), "sha256": sum[:]}, &res); st != 201 {
			t.Fatal("reserve")
		}
		req, _ := http.NewRequest("PUT", ts.URL+"/v1/attachments/"+res.AttachmentID+"/content", bytes.NewReader(data))
		req.Header.Set("Authorization", "Bearer "+c.token)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		if resp.StatusCode != 204 {
			t.Fatalf("upload: %d", resp.StatusCode)
		}
		return res.AttachmentID
	}
	sendCtrl := func(c *client, conv *conversationOut, attIDs []string) (int, map[string]any) {
		recips := make([]map[string]any, 0, len(conv.Recipients))
		for _, r := range conv.Recipients {
			recips = append(recips, map[string]any{"target_device_id": r.DeviceID, "ciphertext": []byte{1, 2, 3}})
		}
		return c.do("POST", "/v1/conversations/"+conv.ID+"/messages", map[string]any{
			"version": 1, "client_message_id": newUUID(), "conversation_revision": conv.Revision,
			"recipient_set_revision": conv.RecipientSetRevision, "recipients": recips,
			"attachment_ids": attIDs, "control": true,
		}, nil)
	}

	// Normal DM control message with attachment keeps attachments and push_jobs (v0.7.6.4 compatibility).
	dm := direct(t, alice, bob)
	dmAtt := makeAttachment(alice)
	if st, m := sendCtrl(alice, dm, []string{dmAtt}); st != 200 {
		t.Fatalf("normal DM control with attachment failed: %d %v", st, m)
	}
	if pushCount(bob.deviceID) != 1 {
		t.Fatal("normal DM control message did not enqueue push_job")
	}
	_, _ = s.db.Exec(ctx, `DELETE FROM push_jobs`)

	// Group: non-muted member control with attachment succeeds and pushes; muted member loses attachment & push.
	grpID := newUUID()
	if st, m := alice.do("POST", "/v1/conversations/groups", map[string]any{
		"group_id": grpID, "kind": "group", "members": []string{bob.userID, carol.userID},
		"state": signedState{Revision: "1", Blob: []byte("g1"), Signature: rnd(64)},
	}, nil); st != 201 {
		t.Fatalf("create group: %d %v", st, m)
	}
	var bobGrp conversationOut
	bob.do("GET", "/v1/conversations/"+grpID, nil, &bobGrp)
	grpAtt := makeAttachment(bob)
	if st, m := sendCtrl(bob, &bobGrp, []string{grpAtt}); st != 200 {
		t.Fatalf("unmuted group control with attachment failed: %d %v", st, m)
	}
	if pushCount(carol.deviceID) != 1 {
		t.Fatal("unmuted group control did not enqueue push_job")
	}
	_, _ = s.db.Exec(ctx, `DELETE FROM push_jobs`)

	if st, _ := alice.do("PUT", "/v1/conversations/"+grpID+"/members/"+bob.userID+"/mute", map[string]int64{"until": -1}, nil); st != 200 {
		t.Fatal("mute failed")
	}
	bobAttMuted := makeAttachment(bob)
	if st, m := sendCtrl(bob, &bobGrp, []string{bobAttMuted}); st != 403 || m["code"] != "muted" {
		t.Fatalf("muted control with attachment: got %d %v", st, m)
	}
	if st, m := sendCtrl(bob, &bobGrp, []string{}); st != 200 {
		t.Fatalf("muted control without attachment failed: %d %v", st, m)
	}
	if pushCount(carol.deviceID) != 0 || pushCount(alice.deviceID) != 0 {
		t.Fatal("muted restricted control created push_jobs")
	}
	for i := 0; i < 19; i++ {
		if st, _ := sendCtrl(bob, &bobGrp, []string{}); st != 200 {
			t.Fatalf("restricted control %d failed: %d", i, st)
		}
	}
	if st, m := sendCtrl(bob, &bobGrp, []string{}); st != 429 || m["code"] != "rate_limited" {
		t.Fatalf("restricted control rate limit not enforced: %d %v", st, m)
	}

	// Channel subscriber control message: rejects attachments, suppresses push, enforces 20/min.
	chanID := newUUID()
	if st, m := alice.do("POST", "/v1/conversations/groups", map[string]any{
		"group_id": chanID, "kind": "channel", "members": []string{bob.userID},
		"state": signedState{Revision: "1", Blob: []byte("ch1"), Signature: rnd(64)},
	}, nil); st != 201 {
		t.Fatalf("create channel: %d %v", st, m)
	}
	var bobChan conversationOut
	bob.do("GET", "/v1/conversations/"+chanID, nil, &bobChan)
	if st, m := sendCtrl(bob, &bobChan, []string{bobAttMuted}); st != 403 || m["code"] != "post_forbidden" {
		t.Fatalf("channel subscriber control with attachment: got %d %v", st, m)
	}
	if st, m := sendCtrl(bob, &bobChan, []string{}); st != 200 {
		t.Fatalf("channel subscriber control without attachment failed: %d %v", st, m)
	}
	if pushCount(alice.deviceID) != 0 {
		t.Fatal("channel subscriber restricted control created push_jobs")
	}
	for i := 0; i < 19; i++ {
		if st, _ := sendCtrl(bob, &bobChan, []string{}); st != 200 {
			t.Fatalf("channel restricted control %d failed: %d", i, st)
		}
	}
	if st, m := sendCtrl(bob, &bobChan, []string{}); st != 429 || m["code"] != "rate_limited" {
		t.Fatalf("channel restricted control rate limit not enforced: %d %v", st, m)
	}
}

func waitWSClosed(t *testing.T, conn *websocket.Conn) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	for {
		if _, _, err := conn.Read(ctx); err != nil {
			return
		}
	}
}

func TestWebSocketSessionRevocationAndCap(t *testing.T) {
	s, ts, mailbox := emailTestServer(t)
	alice := register(t, s, ts, "ws_alice")

	// 1) Device WebSocket cap of 4: 5th closes oldest.
	var conns []*websocket.Conn
	for i := 0; i < 4; i++ {
		c := dialEvents(t, alice, "")
		readHint(t, c)
		conns = append(conns, c)
	}
	c5 := dialEvents(t, alice, "")
	readHint(t, c5)
	waitWSClosed(t, conns[0])

	// 2) Logout disconnects remaining active session sockets.
	if st, _ := alice.do("DELETE", "/v1/sessions/current", nil, nil); st != 204 {
		t.Fatalf("logout: %d", st)
	}
	for _, c := range conns[1:] {
		waitWSClosed(t, c)
	}
	waitWSClosed(t, c5)

	// 3) Re-login and test refresh-reuse family revocation disconnects WS.
	bob := register(t, s, ts, "ws_bob")
	wsBob := dialEvents(t, bob, "")
	readHint(t, wsBob)
	oldRefresh := bob.refresh
	var rot tokensOut
	if st, _ := bob.do("POST", "/v1/sessions/refresh", map[string]string{"refresh_token": oldRefresh}, &rot); st != 200 {
		t.Fatalf("refresh: %d", st)
	}
	bob.token = rot.AccessToken
	wsBob2 := dialEvents(t, bob, "")
	readHint(t, wsBob2)
	_, _ = s.db.Exec(context.Background(), `UPDATE sessions SET replaced_at = now() - interval '5 minutes' WHERE replaced_at IS NOT NULL`)
	if st, _ := bob.do("POST", "/v1/sessions/refresh", map[string]string{"refresh_token": oldRefresh}, nil); st != 401 {
		t.Fatalf("reuse refresh: %d", st)
	}
	waitWSClosed(t, wsBob)
	waitWSClosed(t, wsBob2)

	// 4) Password reset completion disconnects user WS.
	carol := register(t, s, ts, "ws_carol")
	wsCarol := dialEvents(t, carol, "")
	readHint(t, wsCarol)
	if st, _ := (&client{t: t, base: ts.URL}).do("POST", "/v1/accounts/password-reset/request", map[string]string{"login": "ws_carol"}, nil); st != 200 {
		t.Fatal("reset request")
	}
	link := mailbox.latest()
	tok, _ := url.QueryUnescape(link[strings.LastIndex(link, "t=")+2:])
	if st, _ := (&client{t: t, base: ts.URL}).do("POST", "/v1/accounts/password-reset/complete", map[string]string{
		"token": tok, "new_password": "new-secure-password-99",
	}, nil); st != 200 {
		t.Fatal("reset complete")
	}
	waitWSClosed(t, wsCarol)
}

func TestClaimBundlesPerPairRateLimit(t *testing.T) {
	s, ts := testServer(t)
	alice := register(t, s, ts, "claim_alice")
	bob := register(t, s, ts, "claim_bob")
	carol := register(t, s, ts, "claim_carol")
	alice.resolve(bob)
	alice.resolve(carol)

	for i := 0; i < 30; i++ {
		if st, m := alice.do("POST", "/v1/users/"+bob.userID+"/bundles", nil, nil); st != 200 {
			t.Fatalf("claim %d: %d %v", i, st, m)
		}
	}
	if st, m := alice.do("POST", "/v1/users/"+bob.userID+"/bundles", nil, nil); st != 429 || m["code"] != "rate_limited" {
		t.Fatalf("31st claim to bob: %d %v", st, m)
	}
	if st, m := alice.do("POST", "/v1/users/"+carol.userID+"/bundles", nil, nil); st != 200 {
		t.Fatalf("claim to carol affected by bob's pair limit: %d %v", st, m)
	}
}

func TestPasswordSaltTightenedRateLimit(t *testing.T) {
	s, ts := testServer(t)
	alice := register(t, s, ts, "salt_alice")
	anon := &client{t: t, base: ts.URL}
	_ = alice

	for i := 0; i < 20; i++ {
		if st, m := anon.do("POST", "/v1/accounts/password-salt", map[string]string{"login": "salt_alice"}, nil); st != 200 {
			t.Fatalf("salt %d: %d %v", i, st, m)
		}
	}
	if st, m := anon.do("POST", "/v1/accounts/password-salt", map[string]string{"login": "salt_alice"}, nil); st != 429 || m["code"] != "rate_limited" {
		t.Fatalf("21st salt request: %d %v", st, m)
	}
}

func TestQRPollExpiredAndRevokedDevice(t *testing.T) {
	s, ts := testServer(t)
	alice := register(t, s, ts, "qr_alice")
	anon := &client{t: t, base: ts.URL}

	startAndApprove := func(rev string) (string, string, string) {
		pub, _, _ := ed25519.GenerateKey(rand.Reader)
		d := fakeDevice(newUUID(), pub)
		var link struct {
			LinkID     string `json:"link_id"`
			LinkSecret string `json:"link_secret"`
		}
		if st, _ := anon.do("POST", "/v1/devices/qr", map[string]any{"device": d}, &link); st != 201 {
			t.Fatal("qr start")
		}
		if st, m := alice.do("POST", "/v1/devices/qr/"+link.LinkID+"/approve", map[string]any{
			"roster": rosterIn{Revision: rev, Blob: []byte("qr-roster"), Signature: rnd(64)},
			"sealed": rnd(64),
		}, nil); st != 204 {
			t.Fatalf("qr approve: %d %v", st, m)
		}
		return link.LinkID, link.LinkSecret, d.DeviceID
	}
	poll := func(linkID, secret string) (int, map[string]any) {
		req, _ := http.NewRequest("GET", ts.URL+"/v1/devices/qr/"+linkID, nil)
		req.Header.Set("X-Link-Secret", secret)
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		raw, _ := io.ReadAll(resp.Body)
		var out map[string]any
		_ = json.Unmarshal(raw, &out)
		return resp.StatusCode, out
	}

	// Approved QR link that expired before polling must return status=expired without minting a session.
	id1, sec1, _ := startAndApprove("2")
	if _, err := s.db.Exec(context.Background(), `UPDATE device_links SET expires_at = now() - interval '1 minute' WHERE id=$1`, id1); err != nil {
		t.Fatal(err)
	}
	if st, out := poll(id1, sec1); st != 200 || out["status"] != "expired" || out["session"] != nil {
		t.Fatalf("expired approved QR poll: %d %v", st, out)
	}

	// Approved QR link whose device was revoked before polling must return 404.
	id2, sec2, dev2 := startAndApprove("3")
	if st, m := alice.do("DELETE", "/v1/devices/"+dev2, map[string]any{
		"roster": rosterIn{Revision: "4", Blob: []byte("qr-revoke"), Signature: rnd(64)},
	}, nil); st != 204 {
		t.Fatalf("revoke approved device: %d %v", st, m)
	}
	if st, out := poll(id2, sec2); st != 404 {
		t.Fatalf("revoked device QR poll: %d %v", st, out)
	}
}
