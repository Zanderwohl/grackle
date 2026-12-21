package main

import (
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/url"
	"time"
)

type accountPage struct {
	Name    string
	Input   string
	Problem string
	Saved   bool
}

func manageAccount(w http.ResponseWriter, r *http.Request, p player) {
	page := accountPage{Name: p.Name, Input: p.Name}
	if r.Method == http.MethodGet {
		page.Saved = r.URL.Query().Get("saved") == "1"
		render(w, "account.html", page)
		return
	}
	if r.Header.Get("Origin") != site {
		http.Error(w, "Invalid origin", http.StatusForbidden)
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, 2048)
	if err := r.ParseForm(); err != nil {
		http.Error(w, "Invalid name form", http.StatusBadRequest)
		return
	}
	page.Input = r.PostForm.Get("name")
	body, _ := json.Marshal(map[string]string{"name": page.Input})
	res, err := auth(r, http.MethodPost, "/api/me/name", bytes.NewReader(body))
	if err != nil {
		http.Error(w, "Accounts unavailable", http.StatusBadGateway)
		return
	}
	defer res.Body.Close()
	switch res.StatusCode {
	case http.StatusNoContent:
		http.Redirect(w, r, "/account?saved=1", http.StatusSeeOther)
	case http.StatusUnauthorized:
		http.Redirect(w, r, "/login?account=1", http.StatusSeeOther)
	case http.StatusConflict, http.StatusUnprocessableEntity, http.StatusTooManyRequests:
		var problem struct {
			Error   string
			RetryAt int64 `json:"retry_at"`
		}
		if err := json.NewDecoder(io.LimitReader(res.Body, 4096)).Decode(&problem); err != nil || problem.Error == "" {
			http.Error(w, "Accounts unavailable", http.StatusBadGateway)
			return
		}
		page.Problem = problem.Error
		if problem.RetryAt > 0 {
			page.Problem += " Try again at " + time.Unix(problem.RetryAt, 0).UTC().Format("15:04:05 UTC") + "."
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.WriteHeader(res.StatusCode)
		render(w, "account.html", page)
	default:
		http.Error(w, "Accounts unavailable", http.StatusBadGateway)
	}
}

// Hand off the website's current account to the auth service, which owns provider linking.
func manageProviders(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if r.Header.Get("Origin") != site {
		http.Error(w, "Invalid origin", http.StatusForbidden)
		return
	}
	res, err := auth(r, http.MethodPost, "/api/web-code?linked=true", nil)
	if err != nil {
		http.Error(w, "Accounts unavailable", http.StatusBadGateway)
		return
	}
	defer res.Body.Close()
	if res.StatusCode == http.StatusUnauthorized {
		http.Redirect(w, r, "/login?account=1", http.StatusSeeOther)
		return
	}
	var answer struct{ Code string }
	if res.StatusCode != http.StatusOK || json.NewDecoder(io.LimitReader(res.Body, 4096)).Decode(&answer) != nil || answer.Code == "" {
		http.Error(w, "Accounts unavailable", http.StatusBadGateway)
		return
	}
	http.Redirect(w, r, issuer+"/account/enter?code="+url.QueryEscape(answer.Code), http.StatusSeeOther)
}
