package main

import (
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestBundlesSurviveRolloutAndRollback(t *testing.T) {
	source, archive := t.TempDir(), t.TempDir()
	first, second := strings.Repeat("a", 64), strings.Repeat("b", 64)
	shared := strings.Repeat("0", 64) + ".ogg"
	media := filepath.Join(source, "media")
	if err := os.Mkdir(media, 0755); err != nil {
		t.Fatal(err)
	}
	publish := func(version string) {
		t.Helper()
		entries, err := os.ReadDir(media)
		if err != nil {
			t.Fatal(err)
		}
		for _, entry := range entries {
			if err := os.Remove(filepath.Join(media, entry.Name())); err != nil {
				t.Fatal(err)
			}
		}
		if err := os.WriteFile(filepath.Join(media, shared), []byte("shared audio"), 0600); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(media, version+".ogg"), []byte(version), 0600); err != nil {
			t.Fatal(err)
		}
		for file, data := range map[string]string{"version": version, "grackle.js": "js" + version, "grackle_bg.wasm": "wasm" + version, "play.js": "load" + version} {
			if err := os.WriteFile(filepath.Join(source, file), []byte(data), 0600); err != nil {
				t.Fatal(err)
			}
		}
		if _, err := publishBundle(source, archive); err != nil {
			t.Fatal(err)
		}
	}
	third, fourth, fifth := strings.Repeat("c", 64), strings.Repeat("d", 64), strings.Repeat("e", 64)
	publish(first)
	publish(second)
	publish(third)
	a, err := os.Stat(filepath.Join(archive, first, "media", shared))
	if err != nil {
		t.Fatal(err)
	}
	b, err := os.Stat(filepath.Join(archive, third, "media", shared))
	if err != nil {
		t.Fatal(err)
	}
	if !os.SameFile(a, b) {
		t.Fatal("unchanged media takes another copy on rollout")
	}
	publish(first)
	publish(fourth) // Rollback refreshed first, so second must expire.
	if _, err := os.Stat(filepath.Join(archive, second)); !os.IsNotExist(err) {
		t.Fatal("fourth publication kept the oldest version")
	}
	mux := http.NewServeMux()
	registerBundles(mux, archive)
	for _, version := range []string{first, second, third, fourth} {
		w := httptest.NewRecorder()
		mux.ServeHTTP(w, httptest.NewRequest("GET", "/assets/media/"+version+".ogg", nil))
		if version == second {
			if w.Code != 404 {
				t.Fatal("evicted media still served")
			}
		} else if w.Code != 200 || w.Body.String() != version {
			t.Fatal("retained media unavailable")
		}
	}
	for _, version := range []string{first, third, fourth} {
		for file, prefix := range map[string]string{"grackle.js": "js", "grackle_bg.wasm": "wasm", "play.js": "load"} {
			w := httptest.NewRecorder()
			mux.ServeHTTP(w, httptest.NewRequest("GET", "/bundles/"+version+"/"+file, nil))
			if w.Code != 200 || w.Body.String() != prefix+version || !strings.Contains(w.Header().Get("Cache-Control"), "immutable") {
				t.Fatalf("%s: %v", file, w.Result())
			}
		}
	}
	w := httptest.NewRecorder()
	mux.ServeHTTP(w, httptest.NewRequest("GET", "/pkg/grackle.js", nil))
	if w.Header().Get("Location") != "/bundles/"+first+"/grackle.js" {
		t.Fatal("legacy URL lost its original bundle")
	}
	publish(fifth)
	publish(second) // An evicted version can be restored from its image.
	files, err := os.ReadDir(archive)
	if err != nil {
		t.Fatal(err)
	}
	var retained []string
	for _, entry := range files {
		if entry.IsDir() {
			retained = append(retained, entry.Name())
		}
	}
	if strings.Join(retained, ",") != strings.Join([]string{second, fourth, fifth}, ",") {
		t.Fatalf("unexpected retained versions: %v", retained)
	}
	w = httptest.NewRecorder()
	mux.ServeHTTP(w, httptest.NewRequest("GET", "/pkg/grackle.js", nil))
	if w.Code != http.StatusGone {
		t.Fatal("legacy URL should expire with its original bundle")
	}
}

func TestStaleCallbackKeepsCurrentLogin(t *testing.T) {
	r := httptest.NewRequest("GET", "/callback?state=older", nil)
	r.AddCookie(&http.Cookie{Name: flowCookie, Value: "newer.verifier"})
	w := httptest.NewRecorder()
	callback(w, r)
	if w.Code != 400 || len(w.Result().Cookies()) != 0 {
		t.Fatal("stale callback modified the current login")
	}
}
