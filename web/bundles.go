package main

import (
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"syscall"
	"time"
)

func validVersion(s string) bool {
	if len(s) != 64 {
		return false
	}
	_, err := hex.DecodeString(s)
	return err == nil
}

// Publish the image's bundle before serving its play page. Old pages keep reading
// their own immutable directory from the shared volume, including after a rollback.
func publishBundle(source, archive string) (string, error) {
	raw, err := os.ReadFile(filepath.Join(source, "version"))
	if err != nil {
		return "", err
	}
	version := strings.TrimSpace(string(raw))
	if !validVersion(version) {
		return "", fmt.Errorf("invalid bundle version %q", version)
	}
	// Serialize volume changes across container starts. A crash releases the lock.
	dir, err := os.Open(archive)
	if err != nil {
		return "", err
	}
	defer dir.Close()
	if err := syscall.Flock(int(dir.Fd()), syscall.LOCK_EX); err != nil {
		return "", err
	}

	entries, err := os.ReadDir(archive)
	if err != nil {
		return "", err
	}
	var previous []os.FileInfo
	activated := time.Now()
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		if strings.HasPrefix(entry.Name(), ".publish-") {
			if err := os.RemoveAll(filepath.Join(archive, entry.Name())); err != nil {
				return "", err
			}
			continue
		}
		if !validVersion(entry.Name()) {
			continue
		}
		info, err := entry.Info()
		if err != nil {
			return "", err
		}
		if !info.ModTime().Before(activated) {
			activated = info.ModTime().Add(time.Second)
		}
		if entry.Name() != version {
			previous = append(previous, info)
		}
	}
	// Make room before staging any bytes so a rollout never needs four copies.
	sort.SliceStable(previous, func(i, j int) bool { return previous[i].ModTime().After(previous[j].ModTime()) })
	const maxVersions = 3
	for i := maxVersions - 1; i < len(previous); i++ {
		if err := os.RemoveAll(filepath.Join(archive, previous[i].Name())); err != nil {
			return "", err
		}
	}

	target := filepath.Join(archive, version)
	if _, err := os.Stat(target); errors.Is(err, os.ErrNotExist) {
		stage, err := os.MkdirTemp(archive, ".publish-")
		if err != nil {
			return "", err
		}
		defer os.RemoveAll(stage)
		// Media names are content hashes from the WASM build. Reuse identical
		// files across retained versions. Removing a bundle drops its links.
		if err := publishMedia(source, stage, archive, previous[:min(len(previous), maxVersions-1)]); err != nil {
			return "", err
		}
		for _, file := range []string{"play.js", "grackle.js", "grackle_bg.wasm"} {
			if err := copyFile(filepath.Join(stage, file), filepath.Join(source, file)); err != nil {
				return "", err
			}
		}
		if err := os.Rename(stage, target); err != nil {
			return "", err
		}
	} else if err != nil {
		return "", err
	}
	// A rollback counts as the latest activation even when its bytes were already here.
	if err := os.Chtimes(target, activated, activated); err != nil {
		return "", err
	}
	// Pin the pre-versioning URLs to the first deployed bundle for in-flight loads.
	if err := os.Symlink(version, filepath.Join(archive, "legacy")); err != nil && !errors.Is(err, os.ErrExist) {
		return "", err
	}
	return version, nil
}

func validMediaName(name string) bool {
	ext := filepath.Ext(name)
	switch ext {
	case ".wav", ".ogg", ".flac", ".mp3", ".aiff":
		return validVersion(strings.TrimSuffix(name, ext))
	}
	return false
}

func publishMedia(source, stage, archive string, previous []os.FileInfo) error {
	entries, err := os.ReadDir(filepath.Join(source, "media"))
	if err != nil {
		return err
	}
	if err := os.Mkdir(filepath.Join(stage, "media"), 0755); err != nil {
		return err
	}
	for _, entry := range entries {
		name := entry.Name()
		if !validMediaName(name) || !entry.Type().IsRegular() {
			return fmt.Errorf("invalid packaged media file %q", name)
		}
		dst := filepath.Join(stage, "media", name)
		linked := false
		for _, old := range previous {
			err := os.Link(filepath.Join(archive, old.Name(), "media", name), dst)
			if err == nil {
				linked = true
				break
			}
			if !errors.Is(err, os.ErrNotExist) {
				return err
			}
		}
		if !linked {
			if err := copyFile(dst, filepath.Join(source, "media", name)); err != nil {
				return err
			}
		}
	}
	return nil
}

func copyFile(dst, src string) error {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer in.Close()
	out, err := os.Create(dst)
	if err != nil {
		return err
	}
	_, err = io.Copy(out, in)
	return errors.Join(err, out.Close())
}

func registerBundles(mux *http.ServeMux, archive string) {
	mux.HandleFunc("GET /assets/media/{file}", func(w http.ResponseWriter, r *http.Request) {
		name := r.PathValue("file")
		if !validMediaName(name) {
			http.NotFound(w, r)
			return
		}
		versions, err := os.ReadDir(archive)
		if err != nil {
			http.Error(w, "Media unavailable", http.StatusServiceUnavailable)
			return
		}
		for _, version := range versions {
			if !version.IsDir() || !validVersion(version.Name()) {
				continue
			}
			f, err := os.Open(filepath.Join(archive, version.Name(), "media", name))
			if errors.Is(err, os.ErrNotExist) {
				continue
			}
			if err != nil {
				http.Error(w, "Media unavailable", http.StatusServiceUnavailable)
				return
			}
			defer f.Close()
			w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
			http.ServeContent(w, r, name, time.Time{}, f)
			return
		}
		http.NotFound(w, r)
	})
	mux.HandleFunc("GET /bundles/{version}/{file}", func(w http.ResponseWriter, r *http.Request) {
		version, name := r.PathValue("version"), r.PathValue("file")
		if !validVersion(version) || (name != "play.js" && name != "grackle.js" && name != "grackle_bg.wasm") {
			http.NotFound(w, r)
			return
		}
		f, err := os.Open(filepath.Join(archive, version, name))
		if err != nil {
			http.NotFound(w, r)
			return
		}
		defer f.Close()
		info, err := f.Stat()
		if err != nil {
			http.Error(w, "Bundle unavailable", 500)
			return
		}
		if name == "grackle_bg.wasm" {
			w.Header().Set("X-Wasm-Bytes", strconv.FormatInt(info.Size(), 10))
		}
		w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
		http.ServeContent(w, r, name, info.ModTime(), f)
	})
	for _, path := range []string{"/static/play.js", "/pkg/grackle.js", "/pkg/grackle_bg.wasm"} {
		mux.HandleFunc("GET "+path, func(w http.ResponseWriter, r *http.Request) {
			version, err := os.Readlink(filepath.Join(archive, "legacy"))
			if err != nil {
				http.Error(w, "Bundle unavailable", 503)
				return
			}
			if _, err := os.Stat(filepath.Join(archive, version)); errors.Is(err, os.ErrNotExist) {
				http.Error(w, "This game version has expired. Reload the play page.", http.StatusGone)
				return
			}
			http.Redirect(w, r, "/bundles/"+version+"/"+filepath.Base(path), http.StatusTemporaryRedirect)
		})
	}
}
