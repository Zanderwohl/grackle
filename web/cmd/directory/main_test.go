package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/gorilla/websocket"
)

func TestUnlistKeepsInvitesAndConnectedPlayers(t *testing.T) {
	d := &directory{hosts: make(map[string]*host), waiting: make(map[string]*pending)}
	mux := http.NewServeMux()
	mux.HandleFunc("/games", d.list)
	mux.HandleFunc("/host", d.register)
	mux.HandleFunc("/join/{id}", d.join)
	mux.HandleFunc("/attach/{id}", d.attach)
	srv := httptest.NewServer(mux)
	defer srv.Close()
	base := "ws" + strings.TrimPrefix(srv.URL, "http")
	dial := func(path string) *websocket.Conn {
		t.Helper()
		ws, _, err := websocket.DefaultDialer.Dial(base+path, nil)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { ws.Close() })
		return ws
	}
	wait := func(count int) []entry {
		t.Helper()
		for until := time.Now().Add(2 * time.Second); time.Now().Before(until); {
			rec := httptest.NewRecorder()
			d.list(rec, httptest.NewRequest("GET", "/games", nil))
			var entries []entry
			if err := json.Unmarshal(rec.Body.Bytes(), &entries); err != nil {
				t.Fatal(err)
			}
			if len(entries) == count {
				return entries
			}
			time.Sleep(time.Millisecond)
		}
		t.Fatal("listing did not update")
		return nil
	}
	h := dial("/host")
	notice := func(key string) string {
		t.Helper()
		h.SetReadDeadline(time.Now().Add(time.Second))
		var msg map[string]string
		if err := h.ReadJSON(&msg); err != nil || msg[key] == "" {
			t.Fatalf("missing %s: %v", key, err)
		}
		return msg[key]
	}
	invite := notice("invite")
	status := listing{Listed: true, Reply: json.RawMessage(`{"name":"Canyon"}`)}
	if err := h.WriteJSON(status); err != nil {
		t.Fatal(err)
	}
	public := wait(1)[0].ID
	if public == invite {
		t.Fatal("invite exposed in listing")
	}
	player := dial("/join/" + public)
	peer := dial("/attach/" + notice("peer"))
	status.Listed = false
	if err := h.WriteJSON(status); err != nil {
		t.Fatal(err)
	}
	wait(0)
	if conn, res, err := websocket.DefaultDialer.Dial(base+"/join/"+public, nil); err == nil || res.StatusCode != 404 {
		if conn != nil {
			conn.Close()
		}
		t.Fatal("public join survived unlisting")
	}
	forward := func(from, to *websocket.Conn) {
		t.Helper()
		if err := from.WriteMessage(websocket.BinaryMessage, []byte("datagram")); err != nil {
			t.Fatal(err)
		}
		to.SetReadDeadline(time.Now().Add(time.Second))
		kind, b, err := to.ReadMessage()
		if err != nil || kind != websocket.BinaryMessage || string(b) != "datagram" {
			t.Fatalf("bad forwarding: %v", err)
		}
	}
	forward(player, peer)
	forward(peer, player)
	second := dial("/join/" + invite)
	secondPeer := dial("/attach/" + notice("peer"))
	forward(second, secondPeer)
	h.Close()
	player.SetReadDeadline(time.Now().Add(time.Second))
	if _, _, err := player.ReadMessage(); err == nil {
		t.Fatal("host departure left game connected")
	}
}
