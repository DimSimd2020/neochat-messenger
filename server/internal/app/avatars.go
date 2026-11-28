package app

import (
	"bytes"
	"context"
	"image/jpeg"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"time"

	"github.com/jackc/pgx/v5"
)

const maxAvatarSize = 48 << 10

func (s *Server) withImageSlot(ctx context.Context, fn func() error) error {
	if s.imgSem != nil {
		select {
		case s.imgSem <- struct{}{}:
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(10 * time.Second):
			return &apiError{Status: 503, Code: "busy", Message: "Сервер занят, повторите позже", RetryAfterMs: 2000}
		}
		defer func() { <-s.imgSem }()
	}
	return fn()
}

func validateAvatarBounds(data []byte) error {
	if len(data) > maxAvatarSize {
		return errf(413, "bad_avatar", "Аватар: JPEG до 48 КБ и 512×512")
	}
	cfg, err := jpeg.DecodeConfig(bytes.NewReader(data))
	if err != nil || cfg.Width < 1 || cfg.Height < 1 || cfg.Width > 512 || cfg.Height > 512 {
		return errf(400, "bad_avatar", "Аватар: JPEG до 48 КБ и 512×512")
	}
	return nil
}

func reencodeAvatarJPEG(data []byte) ([]byte, error) {
	img, err := jpeg.Decode(bytes.NewReader(data))
	if err != nil {
		return nil, errf(400, "bad_avatar", "Не удалось прочитать аватар")
	}
	var clean bytes.Buffer
	for _, quality := range []int{90, 80, 60, 40} {
		clean.Reset()
		if err := jpeg.Encode(&clean, img, &jpeg.Options{Quality: quality}); err != nil {
			return nil, err
		}
		if clean.Len() <= maxAvatarSize {
			return clean.Bytes(), nil
		}
	}
	return nil, errf(400, "bad_avatar", "Аватар: JPEG до 48 КБ и 512×512")
}

func validateAvatar(data []byte) error {
	if err := validateAvatarBounds(data); err != nil {
		return err
	}
	_, err := reencodeAvatarJPEG(data)
	return err
}

func (s *Server) avatarPath(id string) string {
	return filepath.Join(s.cfg.DataDir, "avatars", id+".jpg")
}

func (s *Server) replaceAvatar(r *http.Request, a *authCtx, id string) error {
	var old string
	var notify []string
	err := s.inTx(r.Context(), func(tx pgx.Tx) error {
		if err := tx.QueryRow(r.Context(), `SELECT avatar FROM users WHERE id=$1 FOR UPDATE`, a.UserID).Scan(&old); err != nil {
			return err
		}
		if id != "" {
			var count int
			if err := tx.QueryRow(r.Context(), `SELECT count(*) FROM profile_photos WHERE user_id=$1`, a.UserID).Scan(&count); err != nil {
				return err
			}
			if count >= maxProfilePhotos {
				return errf(409, "photo_limit", "Можно хранить до 20 фото. Удалите одно из старых")
			}
			if _, err := tx.Exec(r.Context(), `INSERT INTO profile_photos(id,user_id) VALUES($1,$2)`, id, a.UserID); err != nil {
				return err
			}
		}
		if _, err := tx.Exec(r.Context(), `UPDATE users SET avatar=$2 WHERE id=$1`, a.UserID, id); err != nil {
			return err
		}
		var err error
		notify, err = s.emitToRelated(r.Context(), tx, a.UserID, "profile", map[string]string{"user_id": a.UserID})
		return err
	})
	if err != nil {
		return err
	}
	s.hub.notify(notify)
	return nil
}

func (s *Server) handleUploadAvatar(w http.ResponseWriter, r *http.Request, a *authCtx) {
	if !s.limits.allow("avatar:"+a.UserID, 30, time.Hour) {
		s.fail(w, r, errRateLimited(time.Hour))
		return
	}
	data, err := io.ReadAll(io.LimitReader(r.Body, maxAvatarSize+1))
	if err != nil {
		s.fail(w, r, errf(400, "upload_interrupted", "Загрузка прервана"))
		return
	}
	if err := validateAvatarBounds(data); err != nil {
		s.fail(w, r, err)
		return
	}
	var clean []byte
	err = s.withImageSlot(r.Context(), func() error {
		var e error
		clean, e = reencodeAvatarJPEG(data)
		return e
	})
	if err != nil {
		s.fail(w, r, err)
		return
	}
	if err := os.MkdirAll(filepath.Join(s.cfg.DataDir, "avatars"), 0o700); err != nil {
		s.fail(w, r, err)
		return
	}
	id := newUUID()
	if err := os.WriteFile(s.avatarPath(id), clean, 0o600); err != nil {
		s.fail(w, r, err)
		return
	}
	if err := s.replaceAvatar(r, a, id); err != nil {
		os.Remove(s.avatarPath(id))
		s.fail(w, r, err)
		return
	}
	writeJSON(w, 200, map[string]string{"avatar_id": id})
}

func (s *Server) handleDeleteAvatar(w http.ResponseWriter, r *http.Request, a *authCtx) {
	var id string
	if err := s.db.QueryRow(r.Context(), `SELECT avatar FROM users WHERE id=$1`, a.UserID).Scan(&id); err != nil {
		s.fail(w, r, err)
		return
	}
	if id == "" {
		writeJSON(w, 200, map[string]bool{"ok": true})
		return
	}
	r.SetPathValue("photo", id)
	s.handleDeletePhoto(w, r, a)
}

func (s *Server) handleGetAvatar(w http.ResponseWriter, r *http.Request, a *authCtx) {
	id, avatar := r.PathValue("id"), r.PathValue("avatar")
	if !isUUID(avatar) {
		s.fail(w, r, errNotFound)
		return
	}
	allowed, err := s.related(r, a.UserID, id)
	if err != nil {
		s.fail(w, r, err)
		return
	}
	var current bool
	if allowed {
		err = s.db.QueryRow(r.Context(), `SELECT EXISTS(SELECT 1 FROM profile_photos WHERE user_id=$1 AND id=$2)`, nullUUID(id), avatar).Scan(&current)
	}
	if err != nil {
		s.fail(w, r, err)
		return
	}
	if !current {
		s.fail(w, r, errNotFound)
		return
	}
	f, err := os.Open(s.avatarPath(avatar))
	if err != nil {
		s.fail(w, r, errNotFound)
		return
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		s.fail(w, r, err)
		return
	}
	w.Header().Set("Content-Type", "image/jpeg")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	http.ServeContent(w, r, "avatar.jpg", info.ModTime(), f)
}
