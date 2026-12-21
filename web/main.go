// Grackle's LAN site. The auth service owns the accounts and verifies every session.
package main

import (
	"bytes"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"embed"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"html/template"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"

	"github.com/gorilla/websocket"
)

//go:embed templates/*.html
var pages embed.FS
var views = template.Must(template.ParseFS(pages, "templates/*.html"))

const site = "https://dev.grackle.pikaia.space"
const issuer = "https://accounts.dev.grackle.pikaia.space"
const session = "__Host-grackle-session"
const flowCookie = "__Host-grackle-login"

var client = &http.Client{Timeout: 10 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}

func cookie(w http.ResponseWriter, key, value string, age int) {
	http.SetCookie(w, &http.Cookie{Name: key, Value: value, Path: "/", HttpOnly: true, Secure: true, SameSite: http.SameSiteLaxMode, MaxAge: age})
}

func login(w http.ResponseWriter, r *http.Request) {
	random := func() string { var b [32]byte; rand.Read(b[:]); return base64.RawURLEncoding.EncodeToString(b[:]) }
	state, verifier := random(), random()
	if r.URL.Query().Get("play") == "1" {
		state = "play_" + state
	} else if r.URL.Query().Get("account") == "1" {
		state = "account_" + state
	}
	hash := sha256.Sum256([]byte(verifier))
	cookie(w, flowCookie, state+"."+verifier, 600)
	q := url.Values{"browser": {"true"}, "state": {state}, "code_challenge": {base64.RawURLEncoding.EncodeToString(hash[:])}}
	http.Redirect(w, r, issuer+"/onboarding?"+q.Encode(), http.StatusSeeOther)
}

func auth(r *http.Request, method, path string, body io.Reader) (*http.Response, error) {
	req, err := http.NewRequestWithContext(r.Context(), method, "http://grackle-auth:8080"+path, body)
	if err != nil {
		return nil, err
	}
	if c, err := r.Cookie(session); err == nil {
		req.Header.Set("Authorization", "Bearer "+c.Value)
	}
	req.Header.Set("Content-Type", "application/json")
	return client.Do(req)
}

func callback(w http.ResponseWriter, r *http.Request) {
	c, err := r.Cookie(flowCookie)
	if err != nil {
		http.Error(w, "Sign-in expired. Return home and sign in again.", 400)
		return
	}
	state, verifier, ok := strings.Cut(c.Value, ".")
	if !ok || subtle.ConstantTimeCompare([]byte(state), []byte(r.URL.Query().Get("state"))) != 1 {
		http.Error(w, "Invalid sign-in state", 400)
		return
	}
	cookie(w, flowCookie, "", -1)
	body, _ := json.Marshal(map[string]string{"code": r.URL.Query().Get("code"), "code_verifier": verifier, "label": "Grackle LAN website"})
	res, err := auth(r, "POST", "/api/token", bytes.NewReader(body))
	if err != nil {
		http.Error(w, "Accounts unavailable", 502)
		return
	}
	defer res.Body.Close()
	var answer struct {
		Token string `json:"session_token"`
	}
	if res.StatusCode != 200 || json.NewDecoder(res.Body).Decode(&answer) != nil || answer.Token == "" {
		http.Error(w, "Sign-in expired. Return home and sign in again.", 400)
		return
	}
	cookie(w, session, answer.Token, 0)
	destination := "/"
	if strings.HasPrefix(state, "play_") {
		destination = "/play"
	} else if strings.HasPrefix(state, "account_") {
		destination = "/account"
	}
	http.Redirect(w, r, destination, http.StatusSeeOther)
}

type player struct {
	Name     string
	SignedIn bool
}

func account(r *http.Request) (player, error) {
	if _, err := r.Cookie(session); err != nil {
		return player{}, nil
	}
	res, err := auth(r, "GET", "/api/me", nil)
	if err != nil {
		return player{}, err
	}
	defer res.Body.Close()
	if res.StatusCode == 401 {
		return player{}, nil
	}
	var p player
	if res.StatusCode != 200 {
		return p, fmt.Errorf("accounts returned %s", res.Status)
	}
	err = json.NewDecoder(res.Body).Decode(&p)
	p.SignedIn = err == nil
	return p, err
}

func game(w http.ResponseWriter, r *http.Request, bundle string) {
	p, err := account(r)
	if err != nil {
		http.Error(w, "Accounts unavailable", 502)
		return
	}
	if !p.SignedIn {
		switch r.URL.Path {
		case "/account":
			http.Redirect(w, r, "/login?account=1", http.StatusSeeOther)
			return
		case "/play":
			http.Redirect(w, r, "/login?play=1", http.StatusSeeOther)
			return
		case "/socket":
			http.Error(w, "Sign in first", http.StatusUnauthorized)
			return
		}
	}
	switch r.URL.Path {
	case "/account":
		manageAccount(w, r, p)
	case "/socket":
		relay(w, r)
	case "/play":
		render(w, "play.html", struct {
			player
			Bundle string
		}{p, bundle})
	default:
		render(w, "home.html", p)
	}
}
func render(w http.ResponseWriter, name string, data any) {
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	if err := views.ExecuteTemplate(w, name, data); err != nil {
		log.Printf("render %s: %v", name, err)
	}
}

func sessionAction(w http.ResponseWriter, r *http.Request) {
	if r.Header.Get("Origin") != site {
		http.Error(w, "Invalid origin", 403)
		return
	}
	if _, err := r.Cookie(session); err != nil {
		http.Error(w, "Sign in first", 401)
		return
	}
	path := "/api/tickets"
	if r.URL.Path == "/logout" {
		path = "/api/sessions/revoke"
	}
	res, err := auth(r, "POST", path, http.MaxBytesReader(w, r.Body, 2048))
	if err != nil {
		http.Error(w, "Accounts unavailable", 502)
		return
	}
	defer res.Body.Close()
	if r.URL.Path == "/logout" && (res.StatusCode == 204 || res.StatusCode == 401) {
		cookie(w, session, "", -1)
		http.Redirect(w, r, "/", 303)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(res.StatusCode)
	io.CopyN(w, res.Body, 16<<10)
}

var upgrader = websocket.Upgrader{CheckOrigin: func(r *http.Request) bool { return r.Header.Get("Origin") == site }}

func relay(w http.ResponseWriter, r *http.Request) {
	udp, err := net.Dial("udp", os.Getenv("GAME_SERVER"))
	if err != nil {
		http.Error(w, "Game server unavailable", 503)
		return
	}
	defer udp.Close()
	ws, err := upgrader.Upgrade(w, r, nil)
	if err != nil {
		return
	}
	defer ws.Close()
	ws.SetReadLimit(1472)
	go func() {
		defer ws.Close()
		var b [1472]byte
		for {
			udp.SetReadDeadline(time.Now().Add(45 * time.Second))
			n, err := udp.Read(b[:])
			if err != nil {
				return
			}
			ws.SetWriteDeadline(time.Now().Add(5 * time.Second))
			if ws.WriteMessage(websocket.BinaryMessage, b[:n]) != nil {
				return
			}
		}
	}()
	for {
		ws.SetReadDeadline(time.Now().Add(45 * time.Second))
		kind, b, err := ws.ReadMessage()
		if err != nil || kind != websocket.BinaryMessage {
			return
		}
		if _, err = udp.Write(b); err != nil {
			return
		}
	}
}

func main() {
	bundle, err := publishBundle("pkg", "bundles")
	if err != nil {
		log.Fatalf("publish game bundle: %v", err)
	}
	mux := http.NewServeMux()
	for _, p := range []string{"GET /{$}", "GET /play", "GET /socket", "GET /account", "POST /account"} {
		mux.HandleFunc(p, func(w http.ResponseWriter, r *http.Request) { game(w, r, bundle) })
	}
	mux.HandleFunc("GET /login", login)
	mux.HandleFunc("GET /callback", callback)
	mux.HandleFunc("POST /account/providers", manageProviders)
	mux.HandleFunc("POST /ticket", sessionAction)
	mux.HandleFunc("POST /logout", sessionAction)
	mux.HandleFunc("GET /storybook", func(w http.ResponseWriter, r *http.Request) { render(w, "storybook.html", nil) })
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, "ok") })
	registerBundles(mux, "bundles")
	for _, dir := range []string{"/static/", "/assets/default/"} {
		mux.Handle("GET "+dir, http.StripPrefix(dir, http.FileServer(http.Dir("."+dir))))
	}
	server := http.Server{Addr: ":8080", ReadHeaderTimeout: 5 * time.Second, IdleTimeout: time.Minute, Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Referrer-Policy", "no-referrer")
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("X-Frame-Options", "DENY")
		w.Header().Set("Cache-Control", "no-cache")
		if r.URL.Path == "/" || !strings.Contains(r.URL.Path[1:], "/") {
			w.Header().Set("Cache-Control", "no-store")
		}
		if r.URL.Path == "/" || r.URL.Path == "/account" {
			w.Header().Set("Referrer-Policy", "same-origin")
		}
		mux.ServeHTTP(w, r)
	})}
	log.Fatal(server.ListenAndServe())
}
