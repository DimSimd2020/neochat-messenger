package app

import (
	"context"
	"encoding/json"
	"testing"
)

func TestConversationCopyProtection(t *testing.T) {
	s, ts := testServer(t)
	alice := register(t, s, ts, "alice")
	bob := register(t, s, ts, "bob")
	eve := register(t, s, ts, "eve")
	chat := direct(t, alice, bob)
	path := "/v1/conversations/" + chat.ID
	change := func(c *client, rule, action string, rev int64, want int) copyProtection {
		t.Helper()
		var out copyProtection
		status, body := c.do("PUT", path+"/copy-protection", map[string]any{
			"rule": rule, "action": action, "revision": rev,
		}, &out)
		if status != want {
			t.Fatalf("%s %s: got %d, want %d (%v)", rule, action, status, want, body)
		}
		return out
	}

	if chat.CopyProtection.Revision != 0 || len(chat.CopyProtection.Rules) != 0 {
		t.Fatal("existing chats must allow every action by default")
	}
	change(eve, "copy", "block", 0, 404)
	change(alice, "export", "block", 0, 400)
	first := change(alice, "copy", "block", 0, 200)
	if first.Revision != 1 || first.Rules["copy"].By != alice.userID {
		t.Fatal("copy must belong to Alice's account")
	}
	change(bob, "copy", "allow", 1, 403)
	if out := change(bob, "copy", "block", 1, 200); out.Revision != 1 || out.Rules["copy"].By != alice.userID {
		t.Fatal("a repeated block must not replace the original blocker")
	}
	if retry := change(alice, "copy", "block", 0, 409); retry.Revision != 0 {
		t.Fatal("a stale write must fail")
	}
	if out := change(bob, "copy", "request", 1, 200); out.Revision != 2 || !out.Rules["copy"].Requested {
		t.Fatal("request must be persistent and leave the rule blocked")
	}
	if out := change(bob, "copy", "request", 2, 200); out.Revision != 2 {
		t.Fatal("duplicate requests must not generate events")
	}
	change(bob, "forward", "block", 2, 200)
	out := change(alice, "copy", "allow", 3, 200)
	if _, present := out.Rules["copy"]; present || out.Rules["forward"].By != bob.userID {
		t.Fatal("allow must clear exactly the corresponding rule and its request")
	}
	_, cursor := alice.syncAll("")
	change(bob, "screenshot", "block", 4, 200)
	events, _ := alice.syncAll(cursor)
	if len(events) != 1 || events[0].Kind != "copy_protection" {
		t.Fatalf("expected one change after reconnect, got %d", len(events))
	}
	var event struct {
		ID     string         `json:"conversation_id"`
		Policy copyProtection `json:"copy_protection"`
	}
	if err := json.Unmarshal(events[0].Payload, &event); err != nil || event.ID != chat.ID ||
		event.Policy.Revision != 5 || event.Policy.Rules["screenshot"].By != bob.userID {
		t.Fatalf("incorrect sync payload: %+v, %v", event, err)
	}
	var fresh conversationOut
	if status, _ := alice.do("GET", path, nil, &fresh); status != 200 || fresh.CopyProtection.Revision != 5 {
		t.Fatal("conversation must include current policy")
	}
	// An expired feed still provides the latest state, including to devices that missed every update.
	if _, err := s.db.Exec(context.Background(), `DELETE FROM device_events WHERE device_id=$1`, alice.deviceID); err != nil {
		t.Fatal(err)
	}
	var snapshot struct {
		Policies []struct {
			ID     string         `json:"conversation_id"`
			Policy copyProtection `json:"copy_protection"`
		} `json:"copy_protection"`
	}
	if status, _ := alice.do("GET", "/v1/sync?copy_protection=1", nil, &snapshot); status != 200 ||
		len(snapshot.Policies) != 1 || snapshot.Policies[0].ID != chat.ID || snapshot.Policies[0].Policy.Revision != 5 {
		t.Fatal("fresh sync must provide current protection after feed expiration")
	}
	results := make(chan int, 2)
	for _, participant := range []*client{alice, bob} {
		go func() {
			status, _ := participant.do("PUT", path+"/copy-protection", map[string]any{
				"rule": "copy", "action": "block", "revision": 5,
			}, nil)
			results <- status
		}()
	}
	a, b := <-results, <-results
	if !((a == 200 && b == 409) || (a == 409 && b == 200)) {
		t.Fatalf("concurrent block must have one winner, got %d and %d", a, b)
	}
	if status, _ := bob.do("DELETE", "/v1/devices/"+bob.deviceID, nil, nil); status != 204 {
		t.Fatal("could not revoke the test device")
	}
	change(bob, "forward", "allow", 6, 401)
}

func TestCopyProtectionChannelAndMutedMember(t *testing.T) {
	s, ts := testServer(t)
	owner := register(t, s, ts, "cp_owner")
	admin := register(t, s, ts, "cp_admin")
	member := register(t, s, ts, "cp_member")
	carol := register(t, s, ts, "cp_carol")
	for _, u := range []*client{admin, member, carol} {
		owner.resolve(u)
	}
	change := func(c *client, convID, rule, action string, rev int64, want int) copyProtection {
		t.Helper()
		var out copyProtection
		st, body := c.do("PUT", "/v1/conversations/"+convID+"/copy-protection", map[string]any{
			"rule": rule, "action": action, "revision": rev,
		}, &out)
		if st != want {
			t.Fatalf("%s %s (rev=%d): got %d, want %d (%v)", rule, action, rev, st, want, body)
		}
		return out
	}

	// Channel: only owner and admins can block/allow; owner can allow an admin's rule.
	chanID := newUUID()
	if st, m := owner.do("POST", "/v1/conversations/groups", map[string]any{
		"group_id": chanID, "kind": "channel",
		"members": []string{admin.userID, member.userID},
		"admins":  []string{admin.userID},
		"state":   signedState{Revision: "1", Blob: []byte("ch1"), Signature: rnd(64)},
	}, nil); st != 201 {
		t.Fatalf("create channel: %d %v", st, m)
	}
	change(member, chanID, "copy", "block", 0, 403)
	change(member, chanID, "copy", "allow", 0, 403)
	p := change(admin, chanID, "copy", "block", 0, 200)
	if p.Revision != 1 || p.Rules["copy"].By != admin.userID {
		t.Fatalf("admin block failed: %+v", p)
	}
	change(member, chanID, "copy", "allow", 1, 403)
	p = change(member, chanID, "copy", "request", 1, 200)
	if p.Revision != 2 || !p.Rules["copy"].Requested {
		t.Fatalf("subscriber request failed: %+v", p)
	}
	p = change(owner, chanID, "copy", "allow", 2, 200)
	if _, exists := p.Rules["copy"]; exists || p.Revision != 3 {
		t.Fatalf("owner must be allowed to lift admin's rule: %+v", p)
	}
	change(owner, chanID, "screenshot", "block", 3, 200)
	change(admin, chanID, "screenshot", "allow", 4, 403)

	// Group: muted ordinary member cannot block, while non-muted members still can.
	grpID := newUUID()
	if st, m := owner.do("POST", "/v1/conversations/groups", map[string]any{
		"group_id": grpID, "kind": "group",
		"members": []string{member.userID, carol.userID},
		"state":   signedState{Revision: "1", Blob: []byte("gr1"), Signature: rnd(64)},
	}, nil); st != 201 {
		t.Fatalf("create group: %d %v", st, m)
	}
	p = change(member, grpID, "copy", "block", 0, 200)
	if st, m := owner.do("PUT", "/v1/conversations/"+grpID+"/members/"+member.userID+"/mute", map[string]int64{"until": -1}, nil); st != 200 {
		t.Fatalf("mute member: %d %v", st, m)
	}
	change(member, grpID, "forward", "block", p.Revision, 403)
	change(member, grpID, "copy", "block", p.Revision, 403)
	p = change(member, grpID, "copy", "allow", p.Revision, 200)
	p = change(carol, grpID, "forward", "block", p.Revision, 200)
	if p.Rules["forward"].By != carol.userID {
		t.Fatalf("unmuted member block failed: %+v", p)
	}

	// Per-(user, conversation) rate limit of 20/minute (carol already used 1 call above).
	rev := p.Revision
	for i := 0; i < 19; i++ {
		action := "block"
		if i%2 == 0 {
			action = "allow"
		}
		out := change(carol, grpID, "forward", action, rev, 200)
		rev = out.Revision
	}
	change(carol, grpID, "forward", "allow", rev, 429)
}
