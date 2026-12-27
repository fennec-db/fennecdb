package fennecdb_test

// A token as a client's requests carry it. net/http refused one ending in a
// line break, as a file read whole does, at every request and in words of a
// header's; against a stand-in that notes the header as it came.

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"sync"
	"testing"

	fennecdb "github.com/fennec-db/fennecdb/integrations/go"
)

// ways sends a request each way a client has, and hands back each one's error.
func ways(db *fennecdb.Client) []error {
	ctx := context.Background()
	var errs []error
	note := func(_ any, err error) { errs = append(errs, err) }
	note(db.Query(ctx, "get t"))
	note(db.IdempotencyKey("k").Exec(ctx, "put t {n: 1}"))
	note(db.Batch(ctx, fennecdb.Stmt("get t")))
	note(db.QueryRaw(ctx, "get t"))
	note(db.Changes(ctx, 0, 0))
	note(db.Schema(ctx, "", nil, false))
	stream, cancel := context.WithCancel(ctx)
	note(db.Subscribe(stream, "t", nil))
	cancel()
	return append(errs, db.Health(ctx))
}

func TestTheWhiteSpaceAroundATokenIsNoneOfIt(t *testing.T) {
	var mu sync.Mutex
	var came []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		came = append(came, strings.Join(r.Header.Values("Authorization"), "|"))
		_, _ = w.Write([]byte(`{}`))
	}))
	defer srv.Close()
	sent := func(token string) []string {
		mu.Lock()
		came = nil
		mu.Unlock()
		for i, err := range ways(fennecdb.New(srv.URL, fennecdb.WithToken(token))) {
			if err != nil {
				t.Errorf("%q, way %d: %v", token, i, err)
			}
		}
		mu.Lock()
		defer mu.Unlock()
		return came
	}
	for token, want := range map[string]string{
		"s3cr3t": "Bearer s3cr3t", "s3cr3t\n": "Bearer s3cr3t", "s3cr3t\r\n": "Bearer s3cr3t", " \t\f s3cr3t \n\n": "Bearer s3cr3t",
		// White space inside is the token's own, and a letter outside ASCII
		// goes as the server reads it, in UTF-8.
		"two\twords here": "Bearer two\twords here", "s3cr3t-é-ş": "Bearer s3cr3t-é-ş",
		// None, as an empty one is none.
		"\n": "", " \r\n": "", "": "",
	} {
		all := make([]string, 8)
		for i := range all {
			all[i] = want
		}
		if got := sent(token); !reflect.DeepEqual(got, all) {
			t.Errorf("%q was sent as %q", token, got)
		}
	}

	const words = "fennecdb: the token holds a line break or another control character, which no request can send"
	mu.Lock()
	came = nil
	mu.Unlock()
	for _, token := range []string{"s3cr3t\nof two lines", "s3c\rr3t", "s3c\x00r3t", "s3c\x1br3t", "s3cr3t\x7f"} {
		db := fennecdb.New(srv.URL, fennecdb.WithToken(token))
		for i, err := range ways(db) {
			if err == nil || err.Error() != words {
				t.Errorf("%q, way %d: %v", token, i, err)
			}
			if said := fmt.Sprintf("%v %+v %#v", err, err, err); strings.Contains(said, "s3c") || strings.Contains(said, "r3t") {
				t.Errorf("way %d shows the token: %s", i, said)
			}
		}
	}
	if len(came) != 0 {
		t.Errorf("sent all the same: %q", came)
	}
	// Given again, the last one stands.
	if got := ways(fennecdb.New(srv.URL, fennecdb.WithToken("s3c\nr3t"), fennecdb.WithToken("s3cr3t"))); got[0] != nil {
		t.Error(got[0])
	}
}
