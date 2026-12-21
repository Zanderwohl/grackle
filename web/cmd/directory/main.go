// Directory leases and outbound host tunnels for Grackle. All state belongs to
// a live host connection. No message from a player can select a network address.
package main

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"io"
	"log"
	"net/http"
	"os"
	"sync"
	"time"

	"github.com/gorilla/websocket"
)

const packet = 1472
const lease = 20 * time.Second

type listing struct {
	Listed  bool            `json:"listed"`
	Playing bool            `json:"playing"`
	Reply   json.RawMessage `json:"reply"`
}

type entry struct {
	ID      string          `json:"id"`
	Playing bool            `json:"playing"`
	Reply   json.RawMessage `json:"reply"`
}

type host struct {
	conn           *websocket.Conn
	writer         sync.Mutex
	done           chan struct{}
	public, invite string
	status         listing
	updated        time.Time
	players        int
}
type pending struct {
	host   *host
	socket chan *websocket.Conn
	done   chan struct{}
}
type directory struct {
	sync.Mutex
	hosts   map[string]*host // invite id
	waiting map[string]*pending
}

func token() string {
	var b [16]byte
	rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

var upgrade = websocket.Upgrader{CheckOrigin: func(r *http.Request) bool {
	origin := r.Header.Get("Origin")
	return origin == "" || origin == "https://dev.grackle.pikaia.space"
}}

func (d *directory) list(w http.ResponseWriter, r *http.Request) {
	entries := []entry{}
	d.Lock()
	for _, h := range d.hosts {
		if h.status.Listed && time.Since(h.updated) < lease {
			entries = append(entries, entry{h.public, h.status.Playing, h.status.Reply})
		}
	}
	d.Unlock()
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	json.NewEncoder(w).Encode(entries)
}

func (h *host) notify(key, value string) error {
	h.writer.Lock()
	defer h.writer.Unlock()
	h.conn.SetWriteDeadline(time.Now().Add(3 * time.Second))
	return h.conn.WriteJSON(map[string]string{key: value})
}

func (d *directory) register(w http.ResponseWriter, r *http.Request) {
	conn, err := upgrade.Upgrade(w, r, nil)
	if err != nil {
		return
	}
	defer conn.Close()
	conn.SetReadLimit(4096)
	h := &host{conn: conn, invite: token(), done: make(chan struct{})}
	d.Lock()
	if len(d.hosts) >= 256 {
		d.Unlock()
		return
	}
	d.hosts[h.invite] = h
	d.Unlock()
	defer func() { d.Lock(); delete(d.hosts, h.invite); close(h.done); d.Unlock() }()
	if h.notify("invite", h.invite) != nil {
		return
	}
	for {
		conn.SetReadDeadline(time.Now().Add(lease))
		var status listing
		if conn.ReadJSON(&status) != nil || len(status.Reply) == 0 || status.Reply[0] != '{' {
			return
		}
		d.Lock()
		if status.Listed && !h.status.Listed {
			h.public = token()
		}
		h.status = status
		h.updated = time.Now()
		d.Unlock()
	}
}

func (d *directory) join(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	d.Lock()
	var h *host
	for _, candidate := range d.hosts {
		if time.Since(candidate.updated) < lease && (id == candidate.invite || (candidate.status.Listed && id == candidate.public)) {
			h = candidate
			break
		}
	}
	if h == nil {
		d.Unlock()
		http.NotFound(w, r)
		return
	}
	if h.players >= 128 {
		d.Unlock()
		http.Error(w, "Relay full", 503)
		return
	}
	h.players++
	d.Unlock()
	defer func() { d.Lock(); h.players--; d.Unlock() }()
	player, err := upgrade.Upgrade(w, r, nil)
	if err != nil {
		return
	}
	defer player.Close()
	key := token()
	p := &pending{host: h, socket: make(chan *websocket.Conn, 1), done: make(chan struct{})}
	d.Lock()
	d.waiting[key] = p
	d.Unlock()
	defer func() { d.Lock(); delete(d.waiting, key); close(p.done); d.Unlock() }()
	if h.notify("peer", key) != nil {
		return
	}
	select {
	case peer := <-p.socket:
		defer peer.Close()
		stopped := make(chan struct{}, 2)
		copyPackets := func(to, from *websocket.Conn) {
			defer func() { stopped <- struct{}{} }()
			from.SetReadLimit(packet)
			for {
				from.SetReadDeadline(time.Now().Add(45 * time.Second))
				kind, data, err := from.ReadMessage()
				if err != nil || kind != websocket.BinaryMessage {
					return
				}
				to.SetWriteDeadline(time.Now().Add(4 * time.Second))
				if to.WriteMessage(kind, data) != nil {
					return
				}
			}
		}
		go copyPackets(player, peer)
		go copyPackets(peer, player)
		select {
		case <-stopped:
		case <-h.done:
		}
	case <-time.After(8 * time.Second):
	case <-h.done:
	}
}

func (d *directory) attach(w http.ResponseWriter, r *http.Request) {
	key := r.PathValue("id")
	d.Lock()
	p := d.waiting[key]
	delete(d.waiting, key)
	d.Unlock()
	if p == nil {
		http.NotFound(w, r)
		return
	}
	conn, err := upgrade.Upgrade(w, r, nil)
	if err != nil {
		return
	}
	defer conn.Close()
	p.socket <- conn
	select {
	case <-p.done:
	case <-p.host.done:
	}
}
func main() {
	d := &directory{hosts: make(map[string]*host), waiting: make(map[string]*pending)}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /directory/games", d.list)
	mux.HandleFunc("GET /directory/host", d.register)
	mux.HandleFunc("GET /directory/join/{id}", d.join)
	mux.HandleFunc("GET /directory/attach/{id}", d.attach)
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, "ok") })
	addr := os.Getenv("LISTEN")
	if addr == "" {
		addr = ":8080"
	}
	log.Fatal((&http.Server{Addr: addr, Handler: mux, ReadHeaderTimeout: 5 * time.Second, IdleTimeout: time.Minute}).ListenAndServe())
}
