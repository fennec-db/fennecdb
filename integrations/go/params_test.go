package fennecdb

import (
	"bytes"
	"encoding/json"
	"errors"
	"math"
	"net"
	"net/netip"
	"reflect"
	"strconv"
	"strings"
	"testing"
	"time"
)

// A quota's wait is read to the millisecond where the body says it, over
// the whole seconds Retry-After rounds it up to, and in seconds where not.
func TestARefusalsWaitIsReadToTheMillisecond(t *testing.T) {
	e := errorOf(429, []byte(`{"error":"past","quota":"writes","retry_after":1,"retry_after_ms":2}`))
	if e.Quota != QuotaWrites || e.RetryAfter != 2*time.Millisecond {
		t.Fatalf("%+v", e)
	}
	e = errorOf(503, []byte(`{"error":"the tenant is being moved; retry shortly","retry_after":1}`))
	if e.RetryAfter != time.Second {
		t.Fatalf("%+v", e)
	}
}

// A write a node answered after its lease lapsed is told apart from the
// server's own error by its body's outcome, with where it left the
// database; a 500 that says none is http_500 as before.
func TestAWriteWhoseOutcomeIsUnknownSaysSo(t *testing.T) {
	e := errorOf(500, []byte(`{"error":"the write landed","outcome":"unknown","seq":7,"history":"1-00000000000000ab","completed":2,"at":3}`))
	if e.Code != CodeOutcomeUnknown || e.Seq != 7 || e.History != "1-00000000000000ab" || e.Completed != 2 || e.At != 3 {
		t.Fatalf("%+v", e)
	}
	e = errorOf(500, []byte(`{"error":"sync error: disk full"}`))
	if e.Code != "http_500" || e.Seq != 0 {
		t.Fatalf("%+v", e)
	}
}

// A require n else '<reason>' that refused says its reason beside the
// message, and a Batch's stop's beside its At; "" where the statement gave
// none.
func TestARequireThatRefusedSaysItsReason(t *testing.T) {
	e := errorOf(412, []byte("{\"error\":\"no such account (`set accounts` wrote 0 rows, and requires 1)\",\"reason\":\"no such account\"}"))
	if e.Code != CodeUnmet || e.Reason != "no such account" || e.At != -1 {
		t.Fatalf("%+v", e)
	}
	e = errorOf(412, []byte("{\"error\":\"unmet: no account to credit (`set accounts` wrote 0 rows, and requires 1)\",\"completed\":0,\"at\":1,\"reason\":\"no account to credit\"}"))
	if e.At != 1 || e.Completed != 0 || e.Reason != "no account to credit" {
		t.Fatalf("%+v", e)
	}
	e = errorOf(412, []byte("{\"error\":\"`set accounts` wrote 0 rows, and requires 1\"}"))
	if e.Reason != "" {
		t.Fatalf("%+v", e)
	}
}

// Every f32 written reads back through an f64, as the server reads it --
// one in 4 099 of them, a spread over every exponent, and the tie.
func TestEveryF32ReadsBackThroughAnF64(t *testing.T) {
	check := func(f float32) {
		out, err := appendF32(nil, f)
		if err != nil {
			t.Fatal(err)
		}
		back, err := strconv.ParseFloat(string(out), 64)
		if err != nil || math.Float32bits(float32(back)) != math.Float32bits(f) {
			t.Fatalf("%08x went as %s and came back as %08x", math.Float32bits(f), out, math.Float32bits(float32(back)))
		}
	}
	tie := math.Float32frombits(0x15ae43fd)
	check(tie)
	check(-tie)
	if out, _ := appendF32(nil, 0.1); string(out) != "0.1" {
		t.Fatalf("0.1 went as %s", out)
	}
	for bits := uint64(0); bits <= math.MaxUint32; bits += 4099 {
		f := math.Float32frombits(uint32(bits))
		if !math.IsNaN(float64(f)) && !math.IsInf(float64(f), 0) {
			check(f)
		}
	}
}

// A float64 from 2^53 on goes as every digit of the int it is, in a list
// and a map too: encoding/json writes 2^60 as 1152921504606847000, which
// the server reads as another number. Short of 2^53 and from 2^63 on, as
// encoding/json writes it.
func TestAWholeFloatFrom2To53GoesAsEveryDigit(t *testing.T) {
	var buf bytes.Buffer
	p60 := math.Ldexp(1, 60)
	doc := map[string]any{"a": p60, "b": []any{-p60, 1.5}, "c": map[string]any{"d": math.Ldexp(1, 53)}}
	params := []any{p60, -p60, math.Ldexp(1, 63), -math.Ldexp(1, 63), math.Ldexp(1, 53) - 1, 0.5, doc, []any{p60}, "x"}
	if err := writeBody(&buf, "q", params); err != nil {
		t.Fatal(err)
	}
	want := `{"query":"q","params":[1152921504606846976,-1152921504606846976,9223372036854776000,-9223372036854776000,9007199254740991,0.5,` +
		`{"a":1152921504606846976,"b":[-1152921504606846976,1.5],"c":{"d":9007199254740992}},[1152921504606846976],"x"]}`
	if buf.String() != want {
		t.Fatalf("got  %s\nwant %s", buf.String(), want)
	}
	// A map holding none is sent as it is, not copied.
	plain := map[string]any{"a": 1.5, "b": []any{2.5}}
	if reflect.ValueOf(exactly(plain)).Pointer() != reflect.ValueOf(plain).Pointer() {
		t.Fatal("a map holding no such number was copied")
	}
}

type blob []byte

type inner struct {
	Data []byte `json:"data"`
	Kept int
}

type file struct {
	Name  string `json:"name"`
	Body  []byte `json:"body"`
	None  []byte `json:"none"`
	Left  []byte `json:"left,omitempty"`
	Not   []byte `json:"-"`
	Blob  *blob
	Parts [][]byte `json:"parts"`
	By    map[string][]byte
	Any   any `json:"any"`
	Raw   json.RawMessage
	IP    net.IP
	Hash  [3]byte
	inner
	*outer
	Under inner `json:"under"`
	In    *inner
	Data  blob // Go's Data, where inner's is JSON's data
}

type outer struct {
	inner // less near than file's own
	Far   []byte
	*outer
}

// named holds structs embedded under names of their own, by types a caller
// does not export: encoding/json writes them, and reflect hands them to no
// one whole.
type named struct {
	wrap  `json:"wrap"`
	*far  `json:"far,omitempty"`
	*none `json:"none"`
	Title string
	Quote []byte `json:"a\"b"` // no name to encoding/json, which writes the field's
}

type wrap struct {
	inner `json:"inner"`
	Big   int64   `json:"big"`
	In    []inner `json:"in"`
}

type far struct {
	Any any `json:"any"`
}

type none struct{ Data []byte }

// A []byte is the list of its bytes wherever a value goes, as a bytes field
// holds it: encoding/json writes base64, whose letters the field held. What
// writes itself -- a json.RawMessage, a net.IP -- stays as it writes.
func TestBytesGoAsTheirNumbers(t *testing.T) {
	hello := []byte("hi!")
	const list = "[104,105,33]"
	b := blob(hello)
	whole := file{Name: "a", Body: hello, Not: hello, Blob: &b, Parts: [][]byte{hello, nil}, By: map[string][]byte{"k": hello},
		Any: map[string]any{"deep": []any{hello}, "n": 1 << 40}, Raw: json.RawMessage(`{"x": 1}`), IP: net.IPv4(10, 0, 0, 1), Hash: [3]byte{1, 2, 3},
		inner: inner{hello, 1}, outer: &outer{inner: inner{[]byte("far"), 4}, Far: hello}, Under: inner{hello, 2}, In: &inner{hello, 3}, Data: b}
	member := `"name":"a","body":` + list + `,"none":null,"Blob":` + list + `,"parts":[` + list + `,null],"By":{"k":` + list + `},` +
		`"any":{"deep":[` + list + `],"n":1099511627776},"Raw":{"x":1},"IP":"10.0.0.1","Hash":[1,2,3],"Kept":1,"data":` + list +
		`,"Far":` + list + `,"under":{"data":` + list + `,"Kept":2},"In":{"data":` + list + `,"Kept":3},"Data":` + list
	for _, c := range []struct {
		what string
		v    any
		want string
	}{
		{"alone", hello, list},
		{"none", []byte(nil), "null"},
		{"of no length", []byte{}, "[]"},
		{"of a named type", b, list},
		{"in a list and an object", []any{hello, map[string]any{"a": hello, "b": []any{hello}}}, "[" + list + `,{"a":` + list + `,"b":[` + list + "]}]"},
		{"in documents", []map[string]any{{"a": hello}, {"a": 1}}, `[{"a":` + list + `},{"a":1}]`},
		{"in a slice of them", [][]byte{hello, nil}, "[" + list + ",null]"},
		{"in a map by number", map[int][]byte{7: hello}, `{"7":` + list + "}"},
		{"in a map by a number with a name", map[time.Month]inner{1: {hello, 0}}, `{"1":{"data":` + list + `,"Kept":0}}`},
		{"in a map by a type that writes itself", map[netip.Addr][]byte{netip.IPv6Loopback(): hello}, `{"::1":` + list + "}"},
		{"in a struct", whole, "{" + member + "}"},
		{"in a struct pointed to", []*file{&whole}, "[{" + member + "}]"},
		{"in structs embedded under names", named{wrap: wrap{inner{hello, 1}, 1<<60 + 1, []inner{{hello, 2}}}, far: &far{[]any{hello}}, Title: "a", Quote: hello},
			`{"wrap":{"inner":{"data":` + list + `,"Kept":1},"big":1152921504606846977,"in":[{"data":` + list + `,"Kept":2}]},` +
				`"far":{"any":[` + list + `]},"none":null,"Title":"a","Quote":` + list + "}"},
		{"as JSON", json.RawMessage("[1]"), "[1]"},
		{"as an address", net.IPv4(10, 0, 0, 1), `"10.0.0.1"`},
	} {
		var buf bytes.Buffer
		if err := writeBody(&buf, "q", []any{c.v}); err != nil {
			t.Fatalf("%s: %v", c.what, err)
		}
		if got := sorted(t, buf.String()); got != sorted(t, `{"query":"q","params":[`+c.want+`]}`) {
			t.Fatalf("%s:\n got %s\nwant %s", c.what, got, c.want)
		}
	}
	// A document's fields keep a struct's order, a call's arguments are the
	// same values, and one refused by encoding/json is refused still.
	text, params, err := From("files").ToInsert(&whole)
	if err != nil || !strings.HasPrefix(text, "put files {name: $1, body: $2, none: $3, Blob: $4, parts: $5, By: $6, any: $7") {
		t.Fatalf("%q %v", text, err)
	}
	var buf bytes.Buffer
	if err := writeBody(&buf, "q", params); err != nil || !strings.HasPrefix(buf.String(), `{"query":"q","params":["a",`+list+`,null,`+list+`,[`+list+`,null]`) {
		t.Fatalf("%s %v", buf.String(), err)
	}
	text, params, err = From("files").ToInsert(named{wrap: wrap{inner: inner{Data: hello}, Big: 1<<60 + 1}})
	buf.Reset()
	if err2 := writeBody(&buf, "q", params[:1]); err != nil || err2 != nil || text != "put files {wrap: $1, none: $2, Title: $3, Quote: $4}" ||
		buf.String() != `{"query":"q","params":[{"big":1152921504606846977,"in":null,"inner":{"Kept":0,"data":`+list+`}}]}` {
		t.Fatalf("%q %s %v %v", text, buf.String(), err, err2)
	}
	buf.Reset()
	_, params, err = NewCall("keep", &inner{hello, 1}).ToCall()
	buf.Reset()
	if err2 := writeBody(&buf, "q", params); err != nil || err2 != nil || buf.String() != `{"query":"q","params":[{"Kept":1,"data":`+list+`}]}` {
		t.Fatalf("%s %v %v", buf.String(), err, err2)
	}
	type loop struct {
		Data []byte
		Next *loop
	}
	round := &loop{Data: hello}
	round.Next = round
	if err := writeBody(&buf, "q", []any{round}); err == nil || !strings.Contains(err.Error(), "cycle") {
		t.Fatalf("a cycle: %v", err)
	}
}

// sorted is a JSON text with every object's keys in order.
func sorted(t *testing.T, raw string) string {
	t.Helper()
	dec := json.NewDecoder(strings.NewReader(raw))
	dec.UseNumber()
	var v any
	if err := dec.Decode(&v); err != nil {
		t.Fatalf("%s: %v", raw, err)
	}
	out, _ := json.Marshal(v)
	return string(out)
}

// A struct with no []byte in it, and one that might hold one and holds
// none, go as encoding/json writes them, to the byte.
func TestAValueOfNoBytesGoesAsItIs(t *testing.T) {
	type plain struct {
		B int     `json:"b"`
		A string  `json:"a,omitempty"`
		F float64 `json:"f"`
	}
	type open struct {
		Z any `json:"z"`
		M map[string]any
	}
	for _, v := range []any{plain{1, "<x>", 0.1}, open{1.5, map[string]any{"b": 1, "a": nil}}, &open{}, []open{{}}, []string{"b", "a"}, map[string]int{"b": 1}, (*open)(nil)} {
		want, _ := json.Marshal(v)
		var buf bytes.Buffer
		if err := writeBody(&buf, "q", []any{v}); err != nil || buf.String() != `{"query":"q","params":[`+string(want)+"]}" {
			t.Fatalf("%s %v; want %s", buf.String(), err, want)
		}
	}
	// A struct's json field is asked without reflect, which copies each
	// value a map holds: three allocations a document.
	docs := make([]open, 100)
	for i := range docs {
		docs[i].M = map[string]any{"lang": "tr", "rank": i, "tags": []any{"a", "b"}}
	}
	if n := testing.AllocsPerRun(10, func() { exactly(docs) }); n > 10 {
		t.Fatalf("%v allocations to look through 100 documents of no []byte", n)
	}
}

// The body's code is an *Error's ErrorCode beside the status's name, which
// Code keeps; only a non-empty string counts, and a stream's error event
// goes through the same reading.
func TestARefusalsBodyCodeIsItsErrorCode(t *testing.T) {
	e := errorOf(401, []byte(`{"error":"the token has expired","code":"token_expired"}`))
	if e.ErrorCode != ErrorCodeTokenExpired || e.Code != CodeUnauthorized || e.Status != 401 {
		t.Fatalf("%+v", e)
	}
	for _, body := range []string{
		`{"error":"bad token"}`,
		`{"error":"bad token","code":7}`,
		`{"error":"bad token","code":""}`,
		`{"error":"bad token","code":null}`,
	} {
		e = errorOf(401, []byte(body))
		if e.ErrorCode != "" || e.Code != CodeUnauthorized || e.Message != "bad token" {
			t.Fatalf("%s: %+v", body, e)
		}
	}
	ev := eventOf("error", []byte(`{"error":"the token has expired","status":401,"code":"token_expired"}`))
	var se *Error
	if !errors.As(ev.Err, &se) || se.ErrorCode != ErrorCodeTokenExpired || se.Status != 401 {
		t.Fatalf("%+v", ev)
	}
	// A seed's last part names the history its seq is of, after its rows:
	// the caller resumes with since=<seq>@<History>.
	ev = eventOf("seed", []byte(`{"seq":7,"rows":[{"id":1}],"history":"2-00000000000000a7"}`))
	if ev.Type != "seed" || ev.Seq != 7 || len(ev.Rows) != 1 || ev.History != "2-00000000000000a7" {
		t.Fatalf("%+v", ev)
	}
	if ev = eventOf("seed", []byte(`{"seq":7,"rows":[]}`)); ev.History != "" {
		t.Fatalf("a root seed named a history: %+v", ev)
	}
}
