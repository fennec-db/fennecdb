package fennecdb_test

// The query builder: held to integrations/builder-golden.json -- the text and
// parameters the JavaScript builder makes of every chain there -- and run
// against the primary, where each answer is the answer to the same
// statement written by hand.

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"net/http"
	"net/http/httptest"
	"os"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	fennecdb "github.com/fennec-db/fennecdb/integrations/go"
)

// ------------------------------------------------------------ the golden file

// object is a JSON object with its keys in the order written, which is the
// order a chain's object conditions and documents go into the text.
type object struct {
	keys []string
	vals []any
}

func (o object) get(k string) (any, bool) {
	for i, key := range o.keys {
		if key == k {
			return o.vals[i], true
		}
	}
	return nil, false
}

func decodeOrdered(dec *json.Decoder) (any, error) {
	tok, err := dec.Token()
	if err != nil {
		return nil, err
	}
	switch t := tok.(type) {
	case json.Delim:
		switch t {
		case '{':
			var o object
			for dec.More() {
				k, err := dec.Token()
				if err != nil {
					return nil, err
				}
				v, err := decodeOrdered(dec)
				if err != nil {
					return nil, err
				}
				o.keys, o.vals = append(o.keys, k.(string)), append(o.vals, v)
			}
			_, err := dec.Token()
			return o, err
		case '[':
			list := []any{}
			for dec.More() {
				v, err := decodeOrdered(dec)
				if err != nil {
					return nil, err
				}
				list = append(list, v)
			}
			_, err := dec.Token()
			return list, err
		}
	case json.Number:
		if !strings.ContainsAny(t.String(), ".eE") {
			n, err := t.Int64()
			return int(n), err
		}
		return t.Float64()
	}
	return tok, nil
}

type golden struct {
	name   string
	steps  []object
	text   string
	params any // as the file holds them, plain JSON
	err    string
	isErr  bool
}

func loadGolden(t *testing.T) []golden {
	raw, err := os.ReadFile("../builder-golden.json")
	if err != nil {
		t.Fatal(err)
	}
	dec := json.NewDecoder(strings.NewReader(string(raw)))
	dec.UseNumber()
	all, err := decodeOrdered(dec)
	if err != nil {
		t.Fatal(err)
	}
	var plain []map[string]any
	if err := json.Unmarshal(raw, &plain); err != nil {
		t.Fatal(err)
	}
	var out []golden
	for i, c := range all.([]any) {
		o := c.(object)
		g := golden{params: plain[i]["params"]}
		name, _ := o.get("name")
		g.name = name.(string)
		steps, _ := o.get("steps")
		for _, s := range steps.([]any) {
			g.steps = append(g.steps, s.(object))
		}
		if e, ok := o.get("error"); ok {
			g.err, g.isErr = e.(string), true
		} else {
			text, _ := o.get("text")
			g.text = text.(string)
		}
		out = append(out, g)
	}
	return out
}

// untypable are the cases whose chain a Go caller cannot write: the
// compiler refuses them before the builder could.
var untypable = map[string]string{
	"range bounds are numbers":                  "Ranges takes float64s",
	"disjunctive is a boolean":                  "Disjunctive takes no value",
	"fuzzy is true, false or a number of edits": "Fuzzy takes ints, none for the default",
	"prefix is true or false":                   "Prefix takes no value",
}

// held is the case's params by name: each {"$param": [name, value]} of a
// name is the one Param, made at its first sight. runChain empties it for
// each case; an inner query shares its case's.
var held map[string]*fennecdb.Parameter

// value is an argument as a Go caller would hand it over.
func value(x any) any {
	switch v := x.(type) {
	case []any:
		out := make([]any, len(v))
		for i, e := range v {
			out[i] = value(e)
		}
		return out
	case object:
		if d, ok := v.get("$date"); ok {
			t, err := time.Parse(time.RFC3339Nano, d.(string))
			if err != nil {
				panic(err)
			}
			return t
		}
		if f, ok := v.get("$f32"); ok {
			list := f.([]any)
			out := make([]float32, len(list))
			for i, n := range list {
				out[i] = float32(number(n))
			}
			return out
		}
		if n, ok := v.get("$inc"); ok {
			return fennecdb.Inc(value(n))
		}
		if e, ok := v.get("$expr"); ok {
			list := e.([]any)
			params := make([]any, len(list)-1)
			for i, p := range list[1:] {
				params[i] = value(p)
			}
			return fennecdb.Expr(list[0].(string), params...)
		}
		if b, ok := v.get("$bucket"); ok {
			list := strs(b)
			return fennecdb.Bucket(list[0], list[1], list[2:]...)
		}
		if f, ok := v.get("$countDistinct"); ok {
			return fennecdb.CountDistinct(f.(string))
		}
		if d, ok := v.get("$distance"); ok {
			list := d.([]any)
			return fennecdb.Distance(list[0].(string), value(list[1]))
		}
		if f, ok := v.get("$first"); ok {
			list := strs(f)
			return fennecdb.First(list[0], list[1:]...)
		}
		if f, ok := v.get("$last"); ok {
			list := strs(f)
			return fennecdb.Last(list[0], list[1:]...)
		}
		if a, ok := v.get("$as"); ok {
			list := a.([]any)
			return value(list[0]).(fennecdb.Computed).As(list[1].(string))
		}
		if p, ok := v.get("$param"); ok {
			list := p.([]any)
			name := list[0].(string)
			if held[name] == nil {
				held[name] = fennecdb.Param(value(list[1]))
			}
			return held[name]
		}
		// An inner query, as a caller writes one: not bound to a client.
		// TestAnInnerQueryFromTheClient holds one that is.
		if q, ok := v.get("$query"); ok {
			var steps []object
			for _, s := range q.([]any) {
				steps = append(steps, s.(object))
			}
			from, _ := steps[0].get("args")
			b := fennecdb.From(from.([]any)[0].(string))
			for _, s := range steps[1:] {
				op, _ := s.get("op")
				var ok bool
				if b, ok = apply(b, op.(string), stepArgs(s)); !ok {
					panic("no chain step " + op.(string) + " in an inner query")
				}
			}
			return b
		}
		if len(v.keys) == 1 && strings.HasPrefix(v.keys[0], "$") {
			panic("a condition where a value goes: " + v.keys[0])
		}
		m := make(map[string]any, len(v.keys))
		for i, k := range v.keys {
			m[k] = value(v.vals[i])
		}
		return m
	}
	return x
}

func number(x any) float64 {
	switch n := x.(type) {
	case int:
		return float64(n)
	case float64:
		return n
	}
	panic(fmt.Sprintf("not a number: %v", x))
}

func isPlain(o object) bool {
	for _, k := range o.keys {
		if strings.HasPrefix(k, "$") {
			return false
		}
	}
	return true
}

// cond is a condition argument: an object of fields -- Fields, in order --
// or what Or, And, Not and Raw make.
func cond(x any) fennecdb.Cond {
	o := x.(object)
	if v, ok := o.get("$or"); ok {
		return fennecdb.Or(conds(v)...)
	}
	if v, ok := o.get("$and"); ok {
		return fennecdb.And(conds(v)...)
	}
	if v, ok := o.get("$not"); ok {
		return fennecdb.Not(cond(v))
	}
	if v, ok := o.get("$raw"); ok {
		list := v.([]any)
		params := make([]any, len(list)-1)
		for i, p := range list[1:] {
			params[i] = value(p)
		}
		return fennecdb.Raw(list[0].(string), params...)
	}
	pairs := make([]any, 0, 2*len(o.keys))
	for i, k := range o.keys {
		pairs = append(pairs, k, spec(o.vals[i]))
	}
	return fennecdb.Fields(pairs...)
}

func conds(x any) []fennecdb.Cond {
	var out []fennecdb.Cond
	for _, c := range x.([]any) {
		out = append(out, cond(c))
	}
	return out
}

// spec is what a field is held to in an object condition: an operator
// object, or a value.
func spec(x any) any {
	o, ok := x.(object)
	if !ok || !isPlain(o) {
		return value(x)
	}
	pairs := make([]any, 0, 2*len(o.keys))
	for i, k := range o.keys {
		// A distance's comparisons are an operator object too, in order.
		if k == "not" || k == "distance" {
			pairs = append(pairs, k, spec(o.vals[i]))
		} else {
			pairs = append(pairs, k, value(o.vals[i]))
		}
	}
	return fennecdb.Ops(pairs...)
}

// insertOpts is an insert's options, among its documents as Insert takes them.
func insertOpts(o object) []any {
	var out []any
	for i, k := range o.keys {
		if k == "ifAbsent" && o.vals[i].(bool) {
			out = append(out, fennecdb.IfAbsent())
		}
		if k == "require" {
			out = append(out, fennecdb.Require(o.vals[i].(int)))
		}
		if k == "reason" {
			out = append(out, fennecdb.Reason(o.vals[i].(string)))
		}
		// As an update's: JavaScript's true is every field.
		if k == "returning" {
			for _, opt := range options(object{keys: []string{k}, vals: []any{o.vals[i]}}) {
				out = append(out, opt)
			}
		}
	}
	return out
}

func optsOf(x []any, at int) object {
	if len(x) > at {
		return x[at].(object)
	}
	return object{}
}

func options(o object) []fennecdb.Opt {
	var out []fennecdb.Opt
	for i, k := range o.keys {
		v := o.vals[i]
		switch k {
		case "ef":
			out = append(out, fennecdb.Ef(v.(int)))
		case "exact":
			if v.(bool) {
				out = append(out, fennecdb.Exact())
			}
		// JavaScript's true is the default edits, Fuzzy(); false none written.
		case "fuzzy":
			if b, ok := v.(bool); ok {
				if b {
					out = append(out, fennecdb.Fuzzy())
				}
			} else {
				out = append(out, fennecdb.Fuzzy(v.(int)))
			}
		case "prefix":
			if v.(bool) {
				out = append(out, fennecdb.Prefix())
			}
		case "k":
			out = append(out, fennecdb.K(v.(int)))
		case "candidates":
			out = append(out, fennecdb.Candidates(v.(int)))
		case "collate":
			out = append(out, fennecdb.Collate(v.(string)))
		case "all":
			if v.(bool) {
				out = append(out, fennecdb.All())
			}
		case "require":
			out = append(out, fennecdb.Require(v.(int)))
		case "reason":
			out = append(out, fennecdb.Reason(v.(string)))
		case "returning":
			// JavaScript's true is every field, "*" here.
			if b, ok := v.(bool); ok {
				if b {
					out = append(out, fennecdb.Returning("*"))
				}
			} else {
				out = append(out, fennecdb.Returning(strs(v)...))
			}
		// A field, or a list of them: a key over several fields.
		case "on":
			if s, ok := v.(string); ok {
				out = append(out, fennecdb.On(s))
			} else {
				out = append(out, fennecdb.On(strs(v)...))
			}
		case "parentKey":
			if s, ok := v.(string); ok {
				out = append(out, fennecdb.ParentKey(s))
			} else {
				out = append(out, fennecdb.ParentKey(strs(v)...))
			}
		case "required":
			if v.(bool) {
				out = append(out, fennecdb.Required())
			}
		case "limit":
			out = append(out, fennecdb.Limit(v.(int)))
		case "offset":
			out = append(out, fennecdb.Offset(v.(int)))
		case "where":
			out = append(out, fennecdb.Where(cond(v)))
		case "top":
			out = append(out, fennecdb.Top(v.(int)))
		case "ranges":
			var bounds []float64
			for _, b := range v.([]any) {
				switch n := b.(type) {
				case int:
					bounds = append(bounds, float64(n))
				default:
					bounds = append(bounds, n.(float64))
				}
			}
			out = append(out, fennecdb.Ranges(bounds...))
		case "disjunctive":
			if v.(bool) {
				out = append(out, fennecdb.Disjunctive())
			}
		case "pre":
			out = append(out, fennecdb.Pre(v))
		case "post":
			out = append(out, fennecdb.Post(v))
		case "ellipsis":
			out = append(out, fennecdb.Ellipsis(v))
		case "select":
			if s, ok := v.(string); ok {
				out = append(out, fennecdb.Select(s))
			} else {
				out = append(out, fennecdb.Select(value(v).([]any)...))
			}
		case "group":
			if s, ok := v.(string); ok {
				out = append(out, fennecdb.Group(s))
			} else {
				out = append(out, fennecdb.Group(value(v).([]any)...))
			}
		case "order":
			if s, ok := v.(string); ok {
				out = append(out, fennecdb.Sort(s, "asc"))
				continue
			}
			for _, key := range v.([]any) {
				if s, ok := key.(string); ok {
					out = append(out, fennecdb.Sort(s, "asc"))
					continue
				}
				parts := key.([]any)
				dir := "asc"
				if len(parts) > 1 {
					dir = parts[1].(string)
				}
				out = append(out, fennecdb.Sort(parts[0].(string), dir, options(optsOf(parts, 2))...))
			}
		default:
			panic("no option " + k)
		}
	}
	return out
}

func strs(x any) []string {
	var out []string
	for _, s := range x.([]any) {
		out = append(out, s.(string))
	}
	return out
}

func docs(x any) []any {
	if list, ok := x.([]any); ok {
		out := make([]any, len(list))
		for i, d := range list {
			out[i] = doc(d)
		}
		return out
	}
	return []any{doc(x)}
}

func doc(x any) fennecdb.Doc {
	o := x.(object)
	d := fennecdb.Doc{}
	for i, k := range o.keys {
		d = append(d, fennecdb.DocField{Name: k, Value: value(o.vals[i])})
	}
	return d
}

// recorder is a server that answers as fennec-server would and keeps the
// last body it was sent.
type recorder struct {
	mu   sync.Mutex
	body []byte
}

func (r *recorder) ServeHTTP(w http.ResponseWriter, req *http.Request) {
	raw, _ := io.ReadAll(req.Body)
	r.mu.Lock()
	r.body = raw
	r.mu.Unlock()
	var q struct{ Query string }
	json.Unmarshal(raw, &q)
	switch {
	case strings.HasPrefix(q.Query, "put ") || strings.HasPrefix(q.Query, "insert ") ||
		strings.HasPrefix(q.Query, "set ") || strings.HasPrefix(q.Query, "del "):
		io.WriteString(w, `{"affected":0}`)
	case strings.HasSuffix(q.Query, " count"):
		io.WriteString(w, `[{"count":0}]`)
	default:
		io.WriteString(w, `[]`)
	}
}

// outcome is what a chain made: its text and parameters as JSON, or the
// refusal's message.
type outcome struct {
	text   string
	params any
	err    string
}

func stepArgs(s object) []any {
	a, _ := s.get("args")
	if a == nil {
		return nil
	}
	return a.([]any)
}

// apply is one step of a chain that does not end it, or false where op
// ends one: a case's steps and an inner query's alike.
func apply(q *fennecdb.Builder, op string, a []any) (*fennecdb.Builder, bool) {
	switch op {
	case "select":
		return q.Select(value(a).([]any)...), true
	case "where", "orWhere":
		var c fennecdb.Cond
		switch len(a) {
		case 3:
			c = fennecdb.Cmp(a[0].(string), a[1].(string), value(a[2]))
		case 2:
			c = fennecdb.Fields(a[0].(string), spec(a[1]))
		default:
			c = cond(a[0])
		}
		if op == "where" {
			return q.WhereCond(c), true
		}
		return q.OrWhereCond(c), true
	case "near":
		return q.Near(a[0].(string), value(a[1]), options(optsOf(a, 2))...), true
	case "rerank":
		return q.Rerank(a[0].(string), value(a[1]), options(optsOf(a, 2))...), true
	case "match":
		return q.Match(a[0].(string), value(a[1]), options(optsOf(a, 2))...), true
	case "fuse":
		return q.Fuse(options(optsOf(a, 0))...), true
	case "lookup":
		return q.Lookup(a[0].(string), options(optsOf(a, 1))...), true
	case "group":
		return q.Group(value(a).([]any)...), true
	case "highlight":
		return q.Highlight(a[0].(string), options(optsOf(a, 1))...), true
	case "snippet":
		return q.Snippet(a[0].(string), a[1].(int), options(optsOf(a, 2))...), true
	case "facet":
		return q.Facet(a[0].(string), options(optsOf(a, 1))...), true
	case "order":
		// A name, or an expression: Expr, Distance, or one named with As.
		dir := "asc"
		if len(a) > 1 {
			dir = a[1].(string)
		}
		return q.Order(value(a[0]), dir, options(optsOf(a, 2))...), true
	case "limit":
		return q.Limit(a[0].(int)), true
	case "offset":
		return q.Offset(a[0].(int)), true
	case "require":
		return q.Require(a[0].(int), options(optsOf(a, 1))...), true
	}
	return q, false
}

func runChain(t *testing.T, db *fennecdb.Client, rec *recorder, steps []object) outcome {
	ctx := context.Background()
	held = map[string]*fennecdb.Parameter{}
	args := stepArgs
	first := steps[0]
	if op, _ := first.get("op"); op == "call" {
		return runCall(t, db, rec, args(first), steps[1:])
	}
	q := db.From(args(first)[0].(string))
	sent := func(err error) outcome {
		if err != nil {
			return refused(t, err)
		}
		var body struct {
			Query  string
			Params any
		}
		if err := json.Unmarshal(rec.body, &body); err != nil {
			t.Fatal(err)
		}
		return outcome{text: body.Query, params: body.Params}
	}
	for i, s := range steps[1:] {
		op, _ := s.get("op")
		a := args(s)
		last := i == len(steps)-2
		var stepped bool
		if q, stepped = apply(q, op.(string), a); !stepped {
			if !last {
				t.Fatalf("%s ends a chain", op)
			}
			var text string
			var params []any
			var err error
			switch op {
			case "toFennecQL":
				text, params, err = q.ToFennecQL()
			case "toInsert":
				text, params, err = q.ToInsert(append(docs(a[0]), insertOpts(optsOf(a, 1))...)...)
			case "toInsertNew":
				text, params, err = q.ToInsertNew(append(docs(a[0]), insertOpts(optsOf(a, 1))...)...)
			case "toUpdate":
				text, params, err = q.ToUpdate(doc(a[0]), options(optsOf(a, 1))...)
			case "toUpsert":
				text, params, err = q.ToUpsert(docs(a[0]), doc(a[1]), options(optsOf(a, 2))...)
			case "toDelete":
				text, params, err = q.ToDelete(options(optsOf(a, 0))...)
			case "rows":
				_, err = q.Rows(ctx)
				return sent(err)
			case "first":
				_, err = q.First(ctx)
				return sent(err)
			case "count":
				_, err = q.Count(ctx)
				return sent(err)
			case "explain":
				_, err = q.Explain(ctx)
				return sent(err)
			case "insert":
				_, err = q.Insert(ctx, append(docs(a[0]), insertOpts(optsOf(a, 1))...)...)
				return sent(err)
			case "insertNew":
				_, err = q.InsertNew(ctx, append(docs(a[0]), insertOpts(optsOf(a, 1))...)...)
				return sent(err)
			case "update":
				_, err = q.Update(ctx, doc(a[0]), options(optsOf(a, 1))...)
				return sent(err)
			case "upsert":
				_, err = q.Upsert(ctx, docs(a[0]), doc(a[1]), options(optsOf(a, 2))...)
				return sent(err)
			case "delete":
				_, err = q.Delete(ctx, options(optsOf(a, 0))...)
				return sent(err)
			default:
				t.Fatalf("no builder step %s", op)
			}
			if err != nil {
				return refused(t, err)
			}
			// The parameters as the client would write them.
			raw, err := json.Marshal(params)
			if err != nil {
				t.Fatal(err)
			}
			var back any
			json.Unmarshal(raw, &back)
			return outcome{text: text, params: back}
		}
	}
	t.Fatal("a chain ends with a statement")
	return outcome{}
}

// runCall is a chain that starts with `call`: its text and parameters from
// ToCall, and, where it is not refused, the same two as the client sends
// them.
func runCall(t *testing.T, db *fennecdb.Client, rec *recorder, a []any, rest []object) outcome {
	t.Helper()
	if len(rest) != 1 {
		t.Fatalf("a call chain ends with toCall: %v", rest)
	}
	if op, _ := rest[0].get("op"); op != "toCall" {
		t.Fatalf("no builder step %s after call", op)
	}
	var args any
	if len(a) > 1 {
		args = value(a[1])
	}
	var opts []fennecdb.CallOpt
	if o := optsOf(a, 2); len(o.keys) > 0 {
		for i, k := range o.keys {
			if k != "claims" {
				t.Fatalf("no call option %s", k)
			}
			opts = append(opts, fennecdb.Claims(value(o.vals[i])))
		}
	}
	text, params, err := fennecdb.NewCall(a[0].(string), args, opts...).ToCall()
	if err != nil {
		// The client refuses as the builder does, and sends nothing.
		rec.mu.Lock()
		rec.body = nil
		rec.mu.Unlock()
		if _, cerr := db.Call(context.Background(), a[0].(string), args, opts...); cerr == nil || cerr.Error() != err.Error() {
			t.Fatalf("the client's refusal %v, the builder's %v", cerr, err)
		}
		if rec.body != nil {
			t.Fatalf("a refused call was sent: %s", rec.body)
		}
		return refused(t, err)
	}
	raw, err := json.Marshal(params)
	if err != nil {
		t.Fatal(err)
	}
	var back any
	json.Unmarshal(raw, &back)
	got := outcome{text: text, params: back}
	if _, err := db.Call(context.Background(), a[0].(string), args, opts...); err != nil {
		t.Fatal(err)
	}
	var sent struct {
		Query  string
		Params any
	}
	if err := json.Unmarshal(rec.body, &sent); err != nil {
		t.Fatal(err)
	}
	if sent.Query != text || !sameJSON(sent.Params, back) {
		t.Fatalf("the client sent %q %v, the builder made %q %v", sent.Query, sent.Params, text, back)
	}
	return got
}

func refused(t *testing.T, err error) outcome {
	var e *fennecdb.QueryError
	if !errors.As(err, &e) {
		t.Fatalf("not a refusal of the builder's: %v", err)
	}
	return outcome{err: e.Message}
}

// sameJSON compares two decoded JSON values, numbers by value: the file
// writes 1 where encoding/json may write 1, and 0.5 where it writes 0.5,
// but an int and a float of one value are one number to the server.
func sameJSON(a, b any) bool {
	switch x := a.(type) {
	case float64:
		y, ok := b.(float64)
		return ok && (x == y || math.IsNaN(x) && math.IsNaN(y))
	case []any:
		y, ok := b.([]any)
		if !ok || len(x) != len(y) {
			return false
		}
		for i := range x {
			if !sameJSON(x[i], y[i]) {
				return false
			}
		}
		return true
	case map[string]any:
		y, ok := b.(map[string]any)
		if !ok || len(x) != len(y) {
			return false
		}
		for k, v := range x {
			if w, ok := y[k]; !ok || !sameJSON(v, w) {
				return false
			}
		}
		return true
	}
	return reflect.DeepEqual(a, b)
}

func TestBuilderMakesWhatTheGoldenFileSays(t *testing.T) {
	cases := loadGolden(t)
	if len(cases) < 60 {
		t.Fatalf("%d cases", len(cases))
	}
	rec := &recorder{}
	srv := httptest.NewServer(rec)
	defer srv.Close()
	db := fennecdb.New(srv.URL)
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if why, ok := untypable[c.name]; ok {
				t.Skip(why)
			}
			got := runChain(t, db, rec, c.steps)
			if c.isErr {
				if got.err != c.err {
					t.Fatalf("refused with %q (text %q), want %q", got.err, got.text, c.err)
				}
				return
			}
			if got.err != "" {
				t.Fatalf("refused with %q, want %q", got.err, c.text)
			}
			if got.text != c.text {
				t.Fatalf("text\n got %q\nwant %q", got.text, c.text)
			}
			if !sameJSON(got.params, c.params) {
				t.Fatalf("params\n got %v\nwant %v", got.params, c.params)
			}
		})
	}
}

func TestBuilderIsImmutable(t *testing.T) {
	base := fennecdb.From("articles").Where("year", ">=", 2024)
	a := base.Where("tags", "has", "rust")
	b := base.Limit(3)
	c := base.Where("lang", "=", "tr")
	for _, w := range []struct {
		q    *fennecdb.Builder
		text string
	}{
		{base, "get articles where year >= $1"},
		{a, "get articles where year >= $1 and tags has $2"},
		{b, "get articles where year >= $1 limit $2"},
		{c, "get articles where year >= $1 and lang = $2"},
	} {
		text, _, err := w.q.ToFennecQL()
		if err != nil || text != w.text {
			t.Fatalf("%q, %v; want %q", text, err, w.text)
		}
	}
	// The first refusal is the one that comes back, and a step after it
	// changes nothing.
	bad := base.Where("a b", "=", 1).Limit(-1)
	if _, _, err := bad.ToFennecQL(); err == nil || !strings.Contains(err.Error(), `invalid field name: "a b"`) {
		t.Fatalf("%v", err)
	}
	if _, err := fennecdb.From("t").Rows(context.Background()); err == nil || !strings.Contains(err.Error(), "not bound") {
		t.Fatalf("an unbound query ran: %v", err)
	}
}

// A reason that is not UTF-8 is refused: encoding/json would send each bad
// byte as U+FFFD, three bytes, so its length is not the text's.
func TestAReasonNotUTF8IsRefused(t *testing.T) {
	for _, reason := range []string{"\xff", "a\xc3b", "\xed\xa0\x80"} {
		_, _, err := fennecdb.From("t").Where("id", "=", 1).ToDelete(fennecdb.Require(1), fennecdb.Reason(reason))
		if err == nil || !strings.Contains(err.Error(), "a text of 1 to 200 bytes") {
			t.Fatalf("%q: %v", reason, err)
		}
		_, _, err = fennecdb.From("t").Require(1, fennecdb.Reason(reason)).ToFennecQL()
		if err == nil || !strings.Contains(err.Error(), "a text of 1 to 200 bytes") {
			t.Fatalf("%q read: %v", reason, err)
		}
	}
}

// One Opt type serves every step, so the compiler takes any option
// anywhere. One a step does not read is refused by its name, and by the
// step of the chain it is where it is one.
func TestAStepRefusesAnOptionItDoesNotTake(t *testing.T) {
	type o = fennecdb.Opt
	q, doc, v := fennecdb.From("docs"), fennecdb.D("x", 9), []float32{1}
	where := fennecdb.Where(fennecdb.Cmp("owner", "=", "ada"))
	on := fennecdb.On("doc")
	const chain = ": it is a step of the chain, "
	for _, c := range []struct {
		made  func() (string, []any, error)
		words string
	}{
		{func() (string, []any, error) { return q.ToDelete(fennecdb.All(), where) },
			"delete takes All, Require, Reason and Returning, not Where" + chain + "Where or WhereCond"},
		{func() (string, []any, error) { return q.ToDelete(where) },
			"delete takes All, Require, Reason and Returning, not Where" + chain + "Where or WhereCond"},
		{func() (string, []any, error) { return q.Where("owner", "=", "ada").ToUpdate(doc, fennecdb.Limit(1)) },
			"update takes All, Require, Reason and Returning, not Limit" + chain + "Limit"},
		{func() (string, []any, error) { return q.ToInsert(doc, fennecdb.All()) },
			"insert takes IfAbsent, Require, Reason and Returning, not All"},
		// A write is sent to no step its chain refuses: an insert's and an
		// upsert's takes none, an update's and a delete's picks their rows.
		{func() (string, []any, error) { return q.ToInsert(doc, where) },
			"insert takes IfAbsent, Require, Reason and Returning, not Where"},
		{func() (string, []any, error) { return q.ToInsertNew(doc, where) },
			"insertNew takes Require, Reason and Returning, not Where"},
		{func() (string, []any, error) { return q.ToUpsert([]any{doc}, doc, fennecdb.IfAbsent()) },
			"upsert takes Require, Reason and Returning, not IfAbsent"},
		{func() (string, []any, error) { return q.ToUpsert([]any{doc}, doc, fennecdb.Limit(1)) },
			"upsert takes Require, Reason and Returning, not Limit"},
		{func() (string, []any, error) { return q.ToUpdate(doc, fennecdb.All(), fennecdb.Offset(1)) },
			"update takes All, Require, Reason and Returning, not Offset"},
		{func() (string, []any, error) { return q.ToDelete(fennecdb.All(), fennecdb.Select("x")) },
			"delete takes All, Require, Reason and Returning, not Select"},
		{func() (string, []any, error) { return q.ToDelete(fennecdb.All(), fennecdb.Sort("x", "asc")) },
			"delete takes All, Require, Reason and Returning, not Sort" + chain + "Order"},
		{q.Near("e", v, where, fennecdb.Limit(1)).ToFennecQL,
			"near takes Ef and Exact, not Where" + chain + "Where or WhereCond"},
		{q.Match("body", "red", fennecdb.Limit(1)).ToFennecQL,
			"match takes Fuzzy and Prefix, not Limit" + chain + "Limit"},
		{q.Match("body", "red").Rerank("e", v, fennecdb.Ef(9)).ToFennecQL, "rerank takes Candidates alone, not Ef"},
		{q.Lookup("reviews", on, fennecdb.Exact(), fennecdb.Top(2)).ToFennecQL,
			"lookup takes On, ParentKey, Select, Group, Where, Required, Sort, Limit and Offset, not Exact"},
		{q.Lookup("reviews", on, fennecdb.Require(1)).ToFennecQL,
			"lookup takes On, ParentKey, Select, Group, Where, Required, Sort, Limit and Offset, not Require"},
		// One child a parent: the chain's Limit is one row of docs.
		{q.Lookup("reviews", on, fennecdb.Sort("stars", "desc", fennecdb.Limit(1))).ToFennecQL,
			"sort takes Collate alone, not Limit: it is the lookup's own, beside Sort"},
		{q.Lookup("reviews", on, fennecdb.Sort("stars", "desc", fennecdb.Require(1))).ToFennecQL,
			"sort takes Collate alone, not Require"},
		{q.Highlight("body", fennecdb.Ellipsis("...")).ToFennecQL, "highlight takes Pre, Post and Tags, not Ellipsis"},
		{q.Snippet("body", 9, fennecdb.Top(2)).ToFennecQL, "snippet takes Pre, Post, Tags and Ellipsis, not Top"},
		{q.Facet("brand", fennecdb.Limit(2)).ToFennecQL,
			"facet takes Top, Ranges and Disjunctive, not Limit" + chain + "Limit"},
		{q.Fuse(fennecdb.Ef(9)).ToFennecQL, "fuse takes K and Candidates, not Ef"},
		{q.Require(1, fennecdb.Returning("*")).ToFennecQL, "require takes Reason alone, not Returning"},
	} {
		text, _, err := c.made()
		var e *fennecdb.QueryError
		if !errors.As(err, &e) || e.Message != c.words {
			t.Fatalf("%q %v; want %q", text, err, c.words)
		}
	}
	// Each option says its own name, and the step it is where it is one.
	for name, opt := range map[string]o{
		"Ef": fennecdb.Ef(1), "Exact": fennecdb.Exact(), "Fuzzy": fennecdb.Fuzzy(), "Prefix": fennecdb.Prefix(),
		"K": fennecdb.K(1), "Candidates": fennecdb.Candidates(1), "Pre": fennecdb.Pre("a"), "Post": fennecdb.Post("a"),
		"Tags": fennecdb.Tags("a", "b"), "Ellipsis": fennecdb.Ellipsis("a"), "Top": fennecdb.Top(1),
		"Ranges": fennecdb.Ranges(1, 2), "Disjunctive": fennecdb.Disjunctive(), "On": on,
		"ParentKey": fennecdb.ParentKey("a"), "Select" + chain + "Select": fennecdb.Select("a"),
		"Group" + chain + "Group": fennecdb.Group("a"), "Where" + chain + "Where or WhereCond": where,
		"Required": fennecdb.Required(), "Sort" + chain + "Order": fennecdb.Sort("a", "asc"),
		"Limit" + chain + "Limit": fennecdb.Limit(1), "Offset" + chain + "Offset": fennecdb.Offset(1),
		"IfAbsent": fennecdb.IfAbsent(), "All": fennecdb.All(), "Require" + chain + "Require": fennecdb.Require(1),
		"Reason": fennecdb.Reason("a"), "Returning": fennecdb.Returning("*"),
	} {
		if err := q.Order("a", "asc", opt).Err(); err == nil || err.Error() != "fennecdb: order takes Collate alone, not "+name {
			t.Fatalf("%v; want %q", err, name)
		}
	}
	if err := q.Order("a", "asc", fennecdb.Collate("tr"), nil).Err(); err != nil {
		t.Fatal(err)
	}
	if err := q.Near("e", v, fennecdb.Collate("tr")).Err(); err == nil || !strings.HasSuffix(err.Error(), "not Collate") {
		t.Fatal(err)
	}
}

// The list of the fields a user may see, empty, showed them all. A
// variadic alone, `Select(seen...)`, is `Select()`, every field, but in a
// lookup, where none given is no option.
func TestSelectOfAnEmptyListIsRefused(t *testing.T) {
	seen := []string{}
	q := fennecdb.From("docs")
	for i, b := range []*fennecdb.Builder{
		q.Where("id", "=", 1).Select(seen),
		q.Lookup("notes", fennecdb.On("doc_id"), fennecdb.Select(seen)),
		q.Lookup("notes", fennecdb.On("doc_id"), fennecdb.Select()),
	} {
		if _, _, err := b.ToFennecQL(); err == nil || err.Error() != "fennecdb: select names the fields it answers, one at least: '*' is every one" {
			t.Errorf("%d: %v", i, err)
		}
	}
	for i, b := range []*fennecdb.Builder{q.Select("title").Select(), q.Select("title").Select("*")} {
		if text, _, err := b.ToFennecQL(); err != nil || text != "get docs" {
			t.Errorf("%d: %q %v", i, text, err)
		}
	}
}

// What the statement's text is made of is no value: inside a json one, and
// among an Exec's parameters, each went out as the {} its unexported fields
// marshal to, and a filter by an Expr compared with one.
func TestWhatIsTheStatementsTextIsNoValue(t *testing.T) {
	q := fennecdb.From("docs")
	db := fennecdb.New("http://127.0.0.1:1") // refused before anything is sent
	expr := fennecdb.Expr("now()")
	for _, c := range []struct {
		v    any
		what string
	}{
		{expr, "an expr() where a plain value goes"},
		{&expr, "an expr() where a plain value goes"},
		{fennecdb.CountDistinct("a").As("n"), "an expr() where a plain value goes"},
		{fennecdb.Inc(1), "an inc() where a plain value goes"},
		{fennecdb.Raw("a = 1"), "a condition where a plain value goes"},
		{fennecdb.Or(fennecdb.Cmp("a", "=", 1)), "a condition where a plain value goes"},
		{fennecdb.Ops("gte", 5), "an Ops where a plain value goes"},
		{fennecdb.Param(1), "a param() inside a value"},
	} {
		words := "this object cannot be used as a fennecdb value (" + c.what + ")"
		type doc struct {
			At any `json:"at"`
		}
		for i, made := range []func() error{
			func() error { _, _, err := q.ToInsert(fennecdb.D("meta", []any{c.v})); return err },
			func() error { _, _, err := q.ToInsert(doc{At: c.v}); return err },
			func() error {
				_, _, err := q.Where("id", "=", 1).ToUpdate(map[string]any{"meta": map[string]any{"at": c.v}})
				return err
			},
			func() error { _, _, err := q.Where("tags", "has", []any{c.v}).ToDelete(); return err },
			func() error { _, _, err := fennecdb.NewCall("stamp", fennecdb.D("at", c.v)).ToCall(); return err },
			func() error { _, err := db.Exec(context.Background(), "put docs {meta: $1}", c.v); return err },
			func() error {
				_, err := db.Batch(context.Background(), fennecdb.Stmt("put docs $1", []doc{{At: c.v}}))
				return err
			},
		} {
			if err := made(); err == nil || !strings.HasSuffix(err.Error(), "fennecdb: "+words) {
				t.Fatalf("%d: %v; want %q", i, err, words)
			}
		}
	}
	if _, _, err := q.Where("at", ">=", expr).ToFennecQL(); err == nil || !strings.HasSuffix(err.Error(), "(an expr() where a plain value goes)") {
		t.Fatal(err)
	}
	// One refused already says why, and a field's own value is each one's place.
	if _, _, err := q.ToInsert(fennecdb.D("meta", []any{fennecdb.Inc("1")})); err == nil || err.Error() != `fennecdb: inc() takes a number: "1"` {
		t.Fatal(err)
	}
	text, params, err := q.Where("id", "=", 1).ToUpdate(fennecdb.D("at", expr, "n", fennecdb.Inc(1)))
	if err != nil || text != "set docs {at: now(), n: coalesce(n, 0) + $1} where id = $2" || !reflect.DeepEqual(params, []any{1, 1}) {
		t.Fatalf("%q %v %v", text, params, err)
	}
	if err := q.Select(fennecdb.Raw("a = 1")).Err(); err == nil || err.Error() != "fennecdb: invalid field name: fennecdb.Cond" {
		t.Fatal(err)
	}
}

// Two Where of a lookup join with and, as the chain's do: the last alone
// was kept, and showed the children the first was to hide.
func TestALookupsWheresJoin(t *testing.T) {
	ok, stars := fennecdb.Where(fennecdb.Cmp("ok", "=", true)), fennecdb.Where(fennecdb.Cmp("stars", ">", 3))
	const want = "get docs lookup reviews on doc where ok = $1 and stars > $2"
	for range 2 {
		// Twice over the same options: neither keeps the other's.
		text, params, err := fennecdb.From("docs").Lookup("reviews", fennecdb.On("doc"), ok, stars).ToFennecQL()
		if err != nil || text != want || !reflect.DeepEqual(params, []any{true, 3}) {
			t.Fatalf("%q %v %v", text, params, err)
		}
	}
	refused := fennecdb.Where(fennecdb.Cmp("stars", "between", 3))
	if err := fennecdb.From("docs").Lookup("reviews", fennecdb.On("doc"), refused, ok).Err(); err == nil || !strings.Contains(err.Error(), "unknown operator") {
		t.Fatal(err)
	}
}

func TestBuilderTakesMapsAndStructs(t *testing.T) {
	type note struct {
		Title string    `json:"title"`
		Stars int       `json:"stars,omitempty"`
		Embed []float32 `json:"embed"`
	}
	text, params, err := fennecdb.From("notes").ToInsert(
		note{Title: "a", Embed: []float32{0.5}},
		map[string]any{"title": "b", "stars": 3},
		fennecdb.D("title", "c", "stars", 4),
	)
	if err != nil {
		t.Fatal(err)
	}
	if want := "put notes [{title: $1, embed: $2}, {stars: $3, title: $4}, {title: $5, stars: $6}]"; text != want {
		t.Fatalf("%q", text)
	}
	if len(params) != 6 {
		t.Fatalf("%v", params)
	}
	text, _, err = fennecdb.From("notes").WhereCond(fennecdb.Fields("year", map[string]any{"lt": 2030, "gte": 2020})).ToFennecQL()
	if err != nil || text != "get notes where year >= $1 and year < $2" {
		t.Fatalf("%q %v", text, err)
	}
	when := time.Date(2026, 1, 2, 3, 4, 5, 678_000_000, time.FixedZone("x", 3600))
	_, params, _ = fennecdb.From("notes").Where("at", ">=", when).Where("n", "in", []int{1, 2}).ToFennecQL()
	if !reflect.DeepEqual(params, []any{"2026-01-02T02:04:05.678Z", 1, 2}) {
		t.Fatalf("%v", params)
	}
}

// A call's arguments and claims are an object however Go spells one: a
// Params map, a struct with json tags, a Doc, a typed map or a pointer to
// any; nil -- a nil map or pointer too -- is none, and nothing else is an
// object.
func TestACallTakesMapsStructsAndDocs(t *testing.T) {
	type transfer struct {
		From   int       `json:"from"`
		To     int       `json:"to"`
		Amount int       `json:"amount,omitempty"`
		Embed  []float32 `json:"embed"`
	}
	type who struct {
		Sub string `json:"sub"`
	}
	when := time.Date(2026, 1, 2, 3, 4, 5, 678_000_000, time.FixedZone("x", 3600))
	var nilParams fennecdb.Params
	var nilStruct *transfer
	for _, c := range []struct {
		name   string
		args   any
		claims any
		text   string
		params string
	}{
		{"a Params map", fennecdb.Params{"from": 1, "to": 2}, nil,
			"call t $1", `[{"from":1,"to":2}]`},
		{"a struct", transfer{From: 1, To: 2, Embed: []float32{0.5, -1}}, who{Sub: "alice"},
			"call t $1 as $2", `[{"embed":[0.5,-1],"from":1,"to":2},{"sub":"alice"}]`},
		{"a pointer to a struct", &transfer{From: 3, To: 4, Amount: 5}, &who{Sub: "bob"},
			"call t $1 as $2", `[{"amount":5,"embed":null,"from":3,"to":4},{"sub":"bob"}]`},
		{"a Doc", fennecdb.D("from", 1, "at", when), fennecdb.D("sub", "carol"),
			"call t $1 as $2", `[{"at":"2026-01-02T02:04:05.678Z","from":1},{"sub":"carol"}]`},
		{"a typed map", map[string]int{"from": 1, "to": 2}, map[string]string{"sub": "dave"},
			"call t $1 as $2", `[{"from":1,"to":2},{"sub":"dave"}]`},
		{"a time inside", fennecdb.Params{"at": when, "list": []any{when}}, nil,
			"call t $1", `[{"at":"2026-01-02T02:04:05.678Z","list":["2026-01-02T02:04:05.678Z"]}]`},
		{"an empty map is one empty argument", fennecdb.Params{}, fennecdb.Params{},
			"call t $1 as $2", `[{},{}]`},
		{"nil is none", nil, nil, "call t", `[]`},
		{"a nil map is none", nilParams, nilParams, "call t", `[]`},
		{"a nil pointer is none", nilStruct, nilStruct, "call t", `[]`},
	} {
		text, params, err := fennecdb.NewCall("t", c.args, fennecdb.Claims(c.claims)).ToCall()
		if err != nil {
			t.Fatalf("%s: %v", c.name, err)
		}
		raw, err := json.Marshal(params)
		if err != nil || text != c.text || string(raw) != c.params {
			t.Fatalf("%s: %q %s %v; want %q %s", c.name, text, raw, err, c.text, c.params)
		}
	}
	for _, c := range []struct {
		name   string
		args   any
		claims any
		err    string
	}{
		{"a list", []int{1, 2}, nil, "a call's arguments are an object of values by name"},
		{"a text", "from 1", nil, "a call's arguments are an object of values by name"},
		{"a number", 7, nil, "a call's arguments are an object of values by name"},
		{"a time", time.Now(), nil, "a call's arguments are an object of values by name"},
		{"a map by number", map[int]int{1: 2}, nil, "a call's arguments are an object of values by name"},
		{"claims of a list", nil, []string{"alice"}, "a call's claims are an object of values by name"},
		{"claims of a text", fennecdb.Params{}, "alice", "a call's claims are an object of values by name"},
	} {
		_, _, err := fennecdb.NewCall("t", c.args, fennecdb.Claims(c.claims)).ToCall()
		var e *fennecdb.QueryError
		if !errors.As(err, &e) || e.Message != c.err {
			t.Fatalf("%s: %v; want %q", c.name, err, c.err)
		}
	}
	// The name is checked before the arguments, and the arguments before the
	// claims: the first refusal is the one told.
	call := fennecdb.NewCall("a b", []int{1}, fennecdb.Claims("x"))
	if call.Err() == nil || call.Err().Error() != `fennecdb: invalid statement name: "a b"` || call.Name() != "" {
		t.Fatalf("%v %q", call.Err(), call.Name())
	}
	if err := fennecdb.NewCall("t", []int{1}, fennecdb.Claims("x")).Err(); err == nil || !strings.Contains(err.Error(), "arguments") {
		t.Fatalf("%v", err)
	}
	// No text but the name: a hostile value is a parameter.
	text, params, err := fennecdb.NewCall("find", fennecdb.Params{"t": "\"; del docs; --"}, fennecdb.Claims(fennecdb.Params{"sub": "x' or 1=1 --"})).ToCall()
	if err != nil || text != "call find $1 as $2" || len(params) != 2 {
		t.Fatalf("%q %v %v", text, params, err)
	}
}

// A call never changes once made: the maps it was given, and the parameters
// it hands out, are copies.
func TestACallIsImmutable(t *testing.T) {
	args := fennecdb.Params{"from": 1, "tags": []any{"a"}}
	claims := fennecdb.Params{"sub": "alice"}
	call := fennecdb.NewCall("transfer", args, fennecdb.Claims(claims))
	args["from"], args["to"] = 9, 9
	args["tags"].([]any)[0] = "z"
	claims["sub"] = "mallory"
	_, first, err := call.ToCall()
	if err != nil {
		t.Fatal(err)
	}
	first[0].(map[string]any)["from"] = 5
	first[1].(map[string]any)["sub"] = "eve"
	text, again, _ := call.ToCall()
	raw, _ := json.Marshal(again)
	if text != "call transfer $1 as $2" || string(raw) != `[{"from":1,"tags":["a"]},{"sub":"alice"}]` {
		t.Fatalf("%q %s", text, raw)
	}
}

// ------------------------------------------------------ against the primary

type shelfRow struct {
	Title string `json:"title"`
}

func TestBuilderAnswersAreTheTextsAnswers(t *testing.T) {
	ctx := context.Background()
	db := root()
	name, notes := fresh("shelf"), fresh("notes")
	must(db.Exec(ctx, "create collection "+name+" (title text, year int @sorted, lang text @hash, tags [text], body text @text, embed vector<3> @hnsw(cosine))")).of(t)
	must(db.Exec(ctx, "create collection "+notes+" (doc_id int @hash, stars int)")).of(t)
	defer db.Exec(ctx, "drop collection if exists "+name)
	defer db.Exec(ctx, "drop collection if exists "+notes)

	shelf := db.From(name)
	w := must(shelf.Insert(ctx,
		fennecdb.D("title", "Night at the oasis", "year", 2024, "lang", "en", "tags", []string{"desert"}, "body", "a night under the stars at the oasis", "embed", []float32{0.1, 0.2, 0.3}),
		fennecdb.D("title", "Dunes", "year", 2021, "lang", "en", "tags", []string{"desert", "sand"}, "body", "dunes move with the wind", "embed", []float32{0.9, 0.1, 0}),
		fennecdb.D("title", "Kum", "year", 2023, "lang", "tr", "tags", []string{"sand"}, "body", "kum ve rüzgar", "embed", []float32{0.2, 0.8, 0.1}),
	)).of(t)
	if w.Affected != 3 || w.Seq == 0 {
		t.Fatalf("%+v", w)
	}
	must(db.From(notes).Insert(ctx, map[string]any{"doc_id": 1, "stars": 5}, map[string]any{"doc_id": 1, "stars": 3}, map[string]any{"doc_id": 3, "stars": 4})).of(t)

	v := []float32{0.1, 0.2, 0.3}
	for _, p := range []struct {
		q      *fennecdb.Builder
		text   string
		params []any
	}{
		{shelf.Select("title").Where("year", ">=", 2022).Order("year", "desc"),
			"get " + name + " select title where year >= $1 order year desc", []any{2022}},
		{shelf.Select("title").WhereCond(fennecdb.Fields("lang", "en", "tags", fennecdb.Ops("has", "sand"))),
			"get " + name + " select title where lang = $1 and tags has $2", []any{"en", "sand"}},
		{shelf.Select("title").WhereCond(fennecdb.Or(fennecdb.Cmp("lang", "=", "tr"), fennecdb.Cmp("year", "<", 2022))).Order("title", "asc"),
			"get " + name + " select title where lang = $1 or year < $2 order title asc", []any{"tr", 2022}},
		{shelf.Select("title").Near("embed", v).Limit(2),
			"get " + name + " select title near embed $1 limit $2", []any{v, 2}},
		{shelf.Select("title").Match("body", "oasis stars"),
			"get " + name + " select title match body $1", []any{"oasis stars"}},
		{shelf.Select("title").Where("id", "in", []int{1, 3}).Lookup(notes, fennecdb.On("doc_id"), fennecdb.Select("stars"), fennecdb.Sort("stars", "desc")),
			"get " + name + " select title where id in [$1, $2] lookup " + notes + " on doc_id select stars order stars desc", []any{1, 3}},
		{shelf.Select("lang", "count(*)").Group("lang").Order("lang", "asc"),
			"get " + name + " select lang, count(*) group lang order lang asc", nil},
	} {
		text, params, err := p.q.ToFennecQL()
		if err != nil || text != p.text {
			t.Fatalf("%q %v; want %q", text, err, p.text)
		}
		got := must(p.q.Rows(ctx)).of(t)
		want := must(db.Query(ctx, p.text, p.params...)).of(t)
		if len(got) == 0 || !reflect.DeepEqual(got, want) {
			t.Fatalf("%s:\n got %v\nwant %v", text, got, want)
		}
		_ = params
	}
	titles := must(fennecdb.RowsAs[shelfRow](ctx, shelf.Select("title").Order("year", "asc"))).of(t)
	if len(titles) != 3 || titles[0].Title != "Dunes" {
		t.Fatalf("%v", titles)
	}
	if n := must(shelf.Where("lang", "=", "en").Count(ctx)).of(t); n != 2 {
		t.Fatalf("count %d", n)
	}
	if r := must(shelf.Order("year", "asc").First(ctx)).of(t); r["title"] != "Dunes" {
		t.Fatalf("first %v", r)
	}
	if r := must(shelf.Where("lang", "=", "xx").First(ctx)).of(t); r != nil {
		t.Fatalf("first of none %v", r)
	}
	if plan := must(shelf.Near("embed", v).Limit(1).Explain(ctx)).of(t); len(plan) == 0 {
		t.Fatal("no plan")
	}
	// Bare, the or of the Raw took the English rows with the Turkish one.
	tr := shelf.Where("lang", "=", "tr").WhereCond(fennecdb.Raw("year = ? or year = ?", 2023, 2021))
	if n := must(tr.Count(ctx)).of(t); n != 1 {
		t.Fatalf("a raw beside a condition counted %d", n)
	}
	// D% is what begins with a D; contains finds the text anywhere.
	for _, c := range []struct {
		op, text string
		n        int64
	}{{"like", "D%", 1}, {"like", "d%", 0}, {"contains", "D%", 0}, {"contains", "D", 1}, {"~", "u", 2}} {
		if n := must(shelf.Where("title", c.op, c.text).Count(ctx)).of(t); n != c.n {
			t.Fatalf("%s %s counted %d", c.op, c.text, n)
		}
	}
	// A limit picks the rows an ungrouped aggregate folds, so the one First
	// added counted one row of three; one the caller wrote stays theirs.
	folded := shelf.Select("count(*)", "sum(year)")
	if r := must(folded.First(ctx)).of(t); r["count"] != 3.0 || r["sum(year)"] != 6068.0 {
		t.Fatalf("first over an aggregate %v", r)
	}
	if r := must(folded.Order("year", "desc").Limit(2).First(ctx)).of(t); r["count"] != 2.0 {
		t.Fatalf("first over a limited aggregate %v", r)
	}
	if r := must(shelf.Select("lang", "count(*)").Group("lang").Order("lang", "asc").First(ctx)).of(t); r["lang"] != "en" || r["count"] != 2.0 {
		t.Fatalf("first over groups %v", r)
	}
	// Refused, and every row still there.
	ada := fennecdb.Where(fennecdb.Cmp("lang", "=", "en"))
	for _, err := range []error{
		must(shelf.Delete(ctx, fennecdb.All(), ada)).err,
		must(shelf.Update(ctx, fennecdb.D("year", 1), fennecdb.All(), fennecdb.Limit(1))).err,
		must(shelf.Insert(ctx, fennecdb.D("year", 1), ada)).err,
	} {
		var e *fennecdb.QueryError
		if !errors.As(err, &e) {
			t.Fatalf("an option a write does not take: %v", err)
		}
	}
	if r := must(folded.First(ctx)).of(t); r["count"] != 3.0 || r["sum(year)"] != 6068.0 {
		t.Fatalf("a refused write wrote: %v", r)
	}

	if u := must(shelf.Where("lang", "=", "tr").Update(ctx, map[string]any{"year": 2025})).of(t); u.Affected != 1 {
		t.Fatalf("%+v", u)
	}
	if _, err := shelf.Delete(ctx); err == nil {
		t.Fatal("an unfiltered delete went through")
	}
	if d := must(shelf.Where("year", "<", 2022).Delete(ctx)).of(t); d.Affected != 1 {
		t.Fatalf("%+v", d)
	}
	if d := must(shelf.Delete(ctx, fennecdb.All())).of(t); d.Affected != 2 {
		t.Fatalf("%+v", d)
	}
	if n := must(shelf.Count(ctx)).of(t); n != 0 {
		t.Fatalf("count %d", n)
	}
}

// A highlight answers a row's marks as UTF-16 offsets, and a facet's counts
// come beside the rows -- from /query, the builder and /batch alike.
func TestHighlightsAndFacets(t *testing.T) {
	ctx := context.Background()
	db := root()
	name := fresh("marks")
	must(db.Exec(ctx, "create collection "+name+" (kind text, body text @text)")).of(t)
	defer db.Exec(ctx, "drop collection if exists "+name)
	docs := db.From(name)
	must(docs.Insert(ctx,
		fennecdb.D("kind", "note", "body", "rust is fast"),
		fennecdb.D("kind", "note", "body", "rust and go"),
		fennecdb.D("kind", "memo", "body", "rust"),
		fennecdb.D("kind", nil, "body", "go only"),
		fennecdb.D("kind", nil, "body", "go again"),
		fennecdb.D("kind", "note", "body", "notes again"),
	)).of(t)

	rows := must(docs.Select("kind").Highlight("body").Match("body", "rust").Where("kind", "=", "memo").Rows(ctx)).of(t)
	if len(rows) != 1 || !reflect.DeepEqual(rows[0]["highlight(body)"], []any{[]any{0.0, 4.0}}) {
		t.Fatalf("%v", rows)
	}
	tagged := must(docs.Highlight("body", fennecdb.Tags("<b>", "</b>")).Snippet("body", 2).Match("body", "fast").First(ctx)).of(t)
	if tagged["highlight(body)"] != "rust is <b>fast</b>" {
		t.Fatalf("%v", tagged)
	}
	if s, ok := tagged["snippet(body)"].(map[string]any); !ok || s["text"] == nil || s["marks"] == nil {
		t.Fatalf("%v", tagged)
	}

	q := docs.Select("body").Facet("kind").Order("body", "asc").Limit(1)
	a := must(q.Answer(ctx)).of(t)
	want := fennecdb.Facets{{Field: "kind", Counts: []fennecdb.FacetCount{{"note", 3}, {nil, 2}, {"memo", 1}}}}
	if len(a.Rows) != 1 || !reflect.DeepEqual(a.Facets, want) {
		t.Fatalf("%+v", a)
	}
	if got := a.Facets.Of("kind"); len(got) != 3 || a.Facets.Of("other") != nil {
		t.Fatalf("%v", got)
	}
	// Rows keeps handing back the rows alone, as RowsAs and Query do.
	if r := must(q.Rows(ctx)).of(t); len(r) != 1 || r[0]["body"] != "go again" {
		t.Fatalf("%v", r)
	}
	if r := must(fennecdb.RowsAs[map[string]string](ctx, q)).of(t); len(r) != 1 {
		t.Fatalf("%v", r)
	}
	text, params, _ := q.ToFennecQL()
	if r := must(db.Query(ctx, text, params...)).of(t); len(r) != 1 {
		t.Fatalf("%v", r)
	}
	if b := must(db.QueryAnswer(ctx, text, params...)).of(t); !reflect.DeepEqual(b.Facets, want) {
		t.Fatalf("%+v", b)
	}
	// A query without facets answers none; a count with them still counts.
	if b := must(docs.Limit(1).Answer(ctx)).of(t); b.Facets != nil || len(b.Rows) != 1 {
		t.Fatalf("%+v", b)
	}
	if n := must(docs.Where("kind", "=", "note").Facet("kind").Count(ctx)).of(t); n != 3 {
		t.Fatalf("count %d", n)
	}
	out := must(db.Batch(ctx, fennecdb.Stmt(text, params...), fennecdb.Stmt("get "+name+" limit 1"))).of(t)
	if len(out.Results) != 2 || !reflect.DeepEqual(out.Results[0].Facets, want) || len(out.Results[0].Rows) != 1 ||
		out.Results[1].Facets != nil || len(out.Results[1].Rows) != 1 {
		t.Fatalf("%+v", out)
	}
}

// A Param binds once wherever it goes, an in list's elements and Match's
// words too; one Param of another, or words that are not text, are
// refused, and so is a Fuzzy of two numbers.
func TestAParamIsBoundOnce(t *testing.T) {
	who := fennecdb.Param("ada")
	text, params, err := fennecdb.From("docs").
		Where("author", "in", []any{who, "bo", who}).
		Match("body", who, fennecdb.Fuzzy()).
		Where("editor", "=", fennecdb.Param(nil)).
		ToFennecQL()
	want := "get docs where author in [$1, $2, $1] and editor = $3 match body $1 fuzzy"
	if err != nil || text != want || !reflect.DeepEqual(params, []any{"ada", "bo", nil}) {
		t.Fatalf("%q %v %v; want %q", text, params, err, want)
	}
	for _, c := range []struct {
		q   *fennecdb.Builder
		err string
	}{
		{fennecdb.From("docs").Where("a", "=", fennecdb.Param(fennecdb.Param(1))), "param() takes a value, not another param()"},
		{fennecdb.From("docs").Match("body", 7), "match takes its words as text: 7"},
		{fennecdb.From("docs").Match("body", fennecdb.Param(7)), "match takes its words as text: 7"},
		{fennecdb.From("docs").Match("body", "x", fennecdb.Fuzzy(1, 2)), "Fuzzy takes one number of edits, or none for the default: [1 2]"},
	} {
		if _, _, err := c.q.ToFennecQL(); err == nil || err.(*fennecdb.QueryError).Message != c.err {
			t.Fatalf("%v; want %q", err, c.err)
		}
	}
	// A refused Param refuses a write too, and its text never leaves.
	if s, _, err := fennecdb.From("docs").ToInsertNew(fennecdb.D("a", fennecdb.Param(fennecdb.Param(1)))); err == nil || s != "" {
		t.Fatalf("%q %v", s, err)
	}
}

// An inner query is a *Builder, bound to a client or not, in each way a
// condition is written; a refused step of it is the chain's refusal.
func TestAnInnerQueryFromTheClient(t *testing.T) {
	db := fennecdb.New("http://127.0.0.1:1")
	inner := db.From("customers").Select("id").Where("country", "=", "TR")
	want := "get orders where status = $1 and customer in (get customers select id where country = $2)"
	for _, q := range []*fennecdb.Builder{
		db.From("orders").Where("status", "=", "open").Where("customer", "in", inner),
		db.From("orders").WhereCond(fennecdb.Fields("status", "open", "customer", fennecdb.Ops("in", inner))),
		db.From("orders").WhereCond(fennecdb.Fields("status", "open", "customer", map[string]any{"in": inner})),
		fennecdb.From("orders").Where("status", "=", "open").Where("customer", "in", fennecdb.From("customers").Select("id").Where("country", "=", "TR")),
	} {
		text, params, err := q.ToFennecQL()
		if err != nil || text != want || !reflect.DeepEqual(params, []any{"open", "TR"}) {
			t.Fatalf("%q %v %v", text, params, err)
		}
	}
	if _, _, err := db.From("orders").Where("customer", "in", db.From("customers").Select("id").Limit(-1)).ToFennecQL(); err == nil ||
		err.(*fennecdb.QueryError).Message != "limit must be a non-negative integer: -1" {
		t.Fatalf("%v", err)
	}
	// insertNew passes over no held id: that is insert's IfAbsent.
	if _, _, err := db.From("locks").ToInsertNew(fennecdb.D("name", "n"), fennecdb.IfAbsent()); err == nil ||
		err.(*fennecdb.QueryError).Message != "insertNew refuses a held id; to pass over one, insert(docs, { ifAbsent: true })" {
		t.Fatalf("%v", err)
	}
}

// What the builders learned together, answered by the server: a param bound
// once, insertNew refusing a held id whole, an inner query of in, and an
// order by an expression.
func TestParamsInnerQueriesAndInsertNewAgainstTheServer(t *testing.T) {
	ctx := context.Background()
	db := root()
	cust, orders := fresh("cust"), fresh("orders")
	must(db.Exec(ctx, "create collection "+cust+" (country text, tier int)")).of(t)
	must(db.Exec(ctx, "create collection "+orders+" (customer int, n int, item text)")).of(t)
	defer db.Exec(ctx, "drop collection if exists "+cust)
	defer db.Exec(ctx, "drop collection if exists "+orders)

	customers := db.From(cust)
	if w := must(customers.InsertNew(ctx, fennecdb.D("id", 1, "country", "TR", "tier", 2), fennecdb.D("id", 2, "country", "DE", "tier", 3))).of(t); w.Affected != 2 {
		t.Fatalf("%+v", w)
	}
	_, err := customers.InsertNew(ctx, fennecdb.D("id", 3, "country", "FR", "tier", 1), fennecdb.D("id", 1, "country", "TR", "tier", 1))
	var e *fennecdb.Error
	if !errors.As(err, &e) || e.Status != 409 {
		t.Fatalf("a held id: %v", err)
	}
	if n := must(customers.Count(ctx)).of(t); n != 2 {
		t.Fatalf("an insert refused landed in part: %d rows", n)
	}

	must(db.From(orders).Insert(ctx,
		fennecdb.D("customer", 1, "n", 5, "item", "a"),
		fennecdb.D("customer", 2, "n", 9, "item", "b"),
		fennecdb.D("customer", 1, "n", 7, "item", "c"),
	)).of(t)
	q := db.From(orders).Select("item").
		Where("customer", "in", customers.Select("id").Where("country", "=", "TR")).
		Order(fennecdb.Expr("n * 2"), "desc")
	text, params, err := q.ToFennecQL()
	if err != nil {
		t.Fatal(err)
	}
	got := must(q.Rows(ctx)).of(t)
	want := must(db.Query(ctx, text, params...)).of(t)
	if len(got) != 2 || got[0]["item"] != "c" || got[1]["item"] != "a" || !reflect.DeepEqual(got, want) {
		t.Fatalf("%s: %v, by hand %v", text, got, want)
	}

	amount := fennecdb.Param(6)
	take := db.From(orders).WhereCond(fennecdb.Fields("item", "c", "n", fennecdb.Ops("gte", amount)))
	if w := must(take.Update(ctx, fennecdb.D("n", fennecdb.Expr("n - ?", amount)), fennecdb.Require(1))).of(t); w.Affected != 1 {
		t.Fatalf("%+v", w)
	}
	// Now 1, short of the amount: the same statement is refused.
	if _, err := take.Update(ctx, fennecdb.D("n", fennecdb.Expr("n - ?", amount)), fennecdb.Require(1)); !errors.As(err, &e) || e.Status != 412 {
		t.Fatalf("an amount past the balance: %v", err)
	}
}
