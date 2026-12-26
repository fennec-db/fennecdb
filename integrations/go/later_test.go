package fennecdb_test

// What a later 1.x server may say more of, as this release reads it: a new
// member arrives without notice (the HTTP reference), and a client in
// someone's hands is not mended. Against a stand-in, no server saying it
// yet.

import (
	"context"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"reflect"
	"testing"

	fennecdb "github.com/fennec-db/fennecdb/integrations/go"
)

// later is a client of a server answering every request with one status and
// body.
func later(t *testing.T, status int, body string) *fennecdb.Client {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.Copy(io.Discard, r.Body)
		w.WriteHeader(status)
		_, _ = w.Write([]byte(body))
	}))
	t.Cleanup(srv.Close)
	return fennecdb.New(srv.URL)
}

// A page's token, a total beside the facets, a count beside the rows a
// write answers: asked for `facets` too, an answer without them was one row
// holding the whole of it, and a Call's no rows and no error.
func TestAnAnswerIsItsRowsWhateverStandsBesideThem(t *testing.T) {
	ctx := context.Background()
	want := []fennecdb.Row{{"n": 1.0}, {"n": 2.0}}
	brand := fennecdb.Facets{{Field: "brand", Counts: []fennecdb.FacetCount{{Value: "acme", Count: 2}}}}
	for body, facets := range map[string]fennecdb.Facets{
		`{"rows":[{"n":1},{"n":2}],"next":"opaque"}`:                                           nil,
		`{"rows":[{"n":1},{"n":2}],"facets":{"brand":[{"value":"acme","count":2}]},"total":2}`: brand,
		`{"affected":9,"rows":[{"n":1},{"n":2}]}`:                                              nil,
	} {
		db := later(t, 200, body)
		if rows := must(db.Query(ctx, "get t")).of(t); !reflect.DeepEqual(rows, want) {
			t.Errorf("Query of %s: %v", body, rows)
		}
		if rows := must(db.From("t").Rows(ctx)).of(t); !reflect.DeepEqual(rows, want) {
			t.Errorf("Rows of %s: %v", body, rows)
		}
		type row struct{ N int }
		if rows := must(fennecdb.QueryAs[row](ctx, db, "get t")).of(t); !reflect.DeepEqual(rows, []row{{1}, {2}}) {
			t.Errorf("QueryAs of %s: %v", body, rows)
		}
		if a := must(db.QueryAnswer(ctx, "get t")).of(t); !reflect.DeepEqual(a, fennecdb.Answer{Rows: want, Facets: facets}) {
			t.Errorf("QueryAnswer of %s: %+v", body, a)
		}
		// A named statement's text is the server's: its answer changes
		// under a call that did not.
		for _, r := range []fennecdb.Result{
			must(db.Call(ctx, "page", nil)).of(t),
			must(db.Exec(ctx, "del t returning n")).of(t),
		} {
			if !reflect.DeepEqual(r.Rows, want) || !reflect.DeepEqual(r.Facets, facets) {
				t.Errorf("Call or Exec of %s: %+v", body, r)
			}
		}
		many := later(t, 200, `{"ok":1,"results":[`+body+`],"ms":3}`)
		item := must(many.Batch(ctx, fennecdb.Stmt("get t"))).of(t).Results[0]
		if !reflect.DeepEqual(item.Rows, want) || !reflect.DeepEqual(item.Facets, facets) {
			t.Errorf("Batch of %s: %+v", body, item)
		}
	}
}

// A write's count, a create's message, a `rows` that is no list.
func TestAnObjectHoldingNoListOfRowsIsTheOneRowItWas(t *testing.T) {
	ctx := context.Background()
	for body, want := range map[string]struct {
		row    fennecdb.Row
		result fennecdb.Result
	}{
		`{"affected":3,"ms":3}`: {fennecdb.Row{"affected": 3.0, "ms": 3.0}, fennecdb.Result{Affected: 3}},
		`{"message":"made"}`:    {fennecdb.Row{"message": "made"}, fennecdb.Result{Message: "made"}},
		`{"rows":5}`:            {fennecdb.Row{"rows": 5.0}, fennecdb.Result{}},
	} {
		db := later(t, 200, body)
		if rows := must(db.Query(ctx, "put t {n: 1}")).of(t); !reflect.DeepEqual(rows, []fennecdb.Row{want.row}) {
			t.Errorf("Query of %s: %v", body, rows)
		}
		if r := must(db.Call(ctx, "stamp", nil)).of(t); !reflect.DeepEqual(r, want.result) {
			t.Errorf("Call of %s: %+v", body, r)
		}
	}
}

// An apply over rows the code's schema cannot hold answers 409 in a
// statement's words, which read as a plan was a *json.SyntaxError; a plan
// that says them too, as every other refusal does, is the plan still.
func TestARefusedApplyIsThePlanWhereItNamesADifference(t *testing.T) {
	ctx := context.Background()
	const users = "create collection users (email text @unique)"
	const said = "`users.email` cannot be unique"
	for _, body := range []string{`{"error":"` + said + `"}`, `{"error":"` + said + `","refusals":[]}`} {
		_, err := later(t, 409, body).Schema(ctx, users, nil, true)
		if e := statusOf(t, err); e.Status != 409 || e.Message != said {
			t.Errorf("%s: %v", body, err)
		}
	}
	const plan = `"applied":false,"ran":false,"migrations":[],"statements":[],"refusals":[{"kind":"type_changed",` +
		`"collection":"users","field":"email","message":"text there","fix":"a migration"}]`
	for _, body := range []string{`{` + plan + `}`, `{"error":"` + said + `","code":"schema_refused",` + plan + `}`} {
		_, err := later(t, 409, body).Schema(ctx, users, nil, true)
		var refused *fennecdb.SchemaError
		if !errors.As(err, &refused) || len(refused.Refusals) != 1 || refused.Refusals[0].Kind != "type_changed" {
			t.Errorf("%s: %v", body, err)
		}
	}
}
