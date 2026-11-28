package app

import (
	"crypto/rand"
	"fmt"
	"regexp"
	"sync"
	"time"
)

var uuidRe = regexp.MustCompile(`^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$`)

func isUUID(s string) bool { return uuidRe.MatchString(s) }

func newUUID() string {
	b := make([]byte, 16)
	rand.Read(b)
	b[6] = b[6]&0x0f | 0x40
	b[8] = b[8]&0x3f | 0x80
	return fmt.Sprintf("%x-%x-%x-%x-%x", b[0:4], b[4:6], b[6:8], b[8:10], b[10:16])
}

// nullUUID maps invalid input to nil so lookups return "not found" instead of a cast error.
func nullUUID(s string) any {
	if isUUID(s) {
		return s
	}
	return nil
}

const maxLimiterKeys = 100_000

// limiter is a fixed-window counter per key. It lives in memory because the
// service is a single process; a restart only resets the windows.
type limiter struct {
	mu   sync.Mutex
	hits map[string]*window
	done chan struct{}
	once sync.Once
}

type window struct {
	start   time.Time
	expires time.Time
	count   int
}

func newLimiter() *limiter {
	l := &limiter{hits: map[string]*window{}, done: make(chan struct{})}
	t := time.NewTicker(10 * time.Minute)
	go func() {
		defer t.Stop()
		for {
			select {
			case <-l.done:
				return
			case now := <-t.C:
				l.mu.Lock()
				for k, w := range l.hits {
					if now.After(w.expires) {
						delete(l.hits, k)
					}
				}
				l.mu.Unlock()
			}
		}
	}()
	return l
}

func (l *limiter) close() {
	if l == nil {
		return
	}
	l.once.Do(func() {
		close(l.done)
	})
}

func (l *limiter) pruneLocked(now time.Time) {
	for k, w := range l.hits {
		if now.After(w.expires) {
			delete(l.hits, k)
		}
	}
	if len(l.hits) < maxLimiterKeys {
		return
	}
	// If active keys still fill the table, evict down to 90% capacity.
	target := maxLimiterKeys * 9 / 10
	for k := range l.hits {
		delete(l.hits, k)
		if len(l.hits) <= target {
			break
		}
	}
}

func (l *limiter) allow(key string, max int, per time.Duration) bool {
	now := time.Now()
	l.mu.Lock()
	defer l.mu.Unlock()
	w := l.hits[key]
	if w == nil || now.After(w.expires) {
		if w == nil && len(l.hits) >= maxLimiterKeys {
			l.pruneLocked(now)
		}
		w = &window{start: now, expires: now.Add(per)}
		l.hits[key] = w
	}
	w.count++
	return w.count <= max
}
