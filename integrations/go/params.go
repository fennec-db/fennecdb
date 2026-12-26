package fennecdb

import (
	"bytes"
	"encoding"
	"encoding/json"
	"fmt"
	"math"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode"
)

// writeBody writes {"query": ..., "params": [...]}, one line: a batch's
// lines are its statements.
func writeBody(buf *bytes.Buffer, text string, params []any) error {
	if params == nil {
		params = []any{}
	}
	exact := make([]any, len(params))
	for i, p := range params {
		exact[i] = exactly(p)
	}
	b, err := json.Marshal(struct {
		Query  string `json:"query"`
		Params []any  `json:"params"`
	}{text, exact})
	if err != nil {
		return fmt.Errorf("fennecdb: a parameter of %q: %w", text, err)
	}
	buf.Write(b)
	return nil
}

// exactly hands float32s to encoding/json as values that write themselves
// exactly, a float64 from 2^53 on as every digit of the int it is and a
// []byte as its numbers, inside lists and maps too; everything else goes as
// encoding/json writes it -- a string, a number, a bool, nil as null, a
// slice as a list, a map as a json field's object.
func exactly(v any) any {
	switch v := v.(type) {
	case nil, string, bool, int, int64, json.Number, time.Time:
	case float64:
		if wide(v) {
			return digits(v)
		}
	case []byte:
		return byteList(v)
	case map[string]any:
		// Copied only where it holds one: a document goes as a map.
		if holdsOwn(v) {
			out := make(map[string]any, len(v))
			for k, x := range v {
				out[k] = exactly(x)
			}
			return out
		}
	case float32:
		return f32(v)
	case []float32:
		return vec32(v)
	case [][]float32:
		out := make([]any, len(v))
		for i, x := range v {
			out[i] = vec32(x)
		}
		return out
	case []any:
		out := make([]any, len(v))
		for i, x := range v {
			out[i] = exactly(x)
		}
		return out
	case []map[string]any:
		if holdsOwn(v) {
			out := make([]any, len(v))
			for i, x := range v {
				out[i] = exactly(x)
			}
			return out
		}
	default:
		return typed(v)
	}
	return v
}

// wide is a float64 from 2^53 up to 2^63 either side, every one whole:
// encoding/json writes its shortest digits, 2^60 as 1152921504606847000,
// which the server reads as that int -- another number than 2^60, as an
// int and a float compare by their true values -- and found none of
// 2^60's rows. From 2^63 on the server reads the digits as a float again.
func wide(f float64) bool {
	a := math.Abs(f)
	return a >= 1<<53 && a < 1<<63
}

// holdsOwn says whether a map, or a list in it, holds a float64 wide takes
// or a value a []byte may be in.
func holdsOwn(v any) bool {
	switch v := v.(type) {
	case nil, string, bool, int, int64, json.Number, time.Time, []float32:
		return false
	case float64:
		return wide(v)
	case map[string]any:
		for _, x := range v {
			if holdsOwn(x) {
				return true
			}
		}
		return false
	case []any:
		for _, x := range v {
			if holdsOwn(x) {
				return true
			}
		}
		return false
	case []map[string]any:
		for _, x := range v {
			if holdsOwn(x) {
				return true
			}
		}
		return false
	}
	return shapeOf(reflect.TypeOf(v)).may
}

// digits is a float64 wide takes, written as every digit of the int it is.
type digits float64

func (f digits) MarshalJSON() ([]byte, error) { return strconv.AppendInt(nil, int64(f), 10), nil }

// byteList is a []byte as the list of its numbers, what a bytes field holds
// and every other client sends. encoding/json writes one as base64, which
// the field takes as the text it is: it held the base64's letters, and a
// []byte read those back.
type byteList []byte

func (b byteList) MarshalJSON() ([]byte, error) {
	if b == nil {
		return []byte("null"), nil
	}
	out := make([]byte, 0, len(b)*4+2)
	out = append(out, '[')
	for i, x := range b {
		if i > 0 {
			out = append(out, ',')
		}
		out = strconv.AppendUint(out, uint64(x), 10)
	}
	return append(out, ']'), nil
}

// typed is a value of a type of the caller's -- a struct, a slice of them, a
// map of slices -- with each []byte in it a byteList. One with none in it
// goes as it came.
func typed(v any) any {
	var w unpacker
	if out, held := w.unpacked(reflect.ValueOf(v)); held {
		return out
	}
	return v
}

// shape is what encoding/json makes of a type, as far as a []byte goes.
type shape struct {
	may            bool // one may be in a value of it, or an interface that may hold one
	bytes          bool // it is one, written as base64
	itself, target bool // it writes itself, or a pointer to it does: json.RawMessage, time.Time
	fields         []field
}

// field is a struct's member a []byte may be in, an embedded struct's among
// them, by the name encoding/json gives it.
type field struct {
	name        string
	index       []int
	tagged, may bool
}

var (
	marshaler     = reflect.TypeFor[json.Marshaler]()
	textMarshaler = reflect.TypeFor[encoding.TextMarshaler]()
	shapes        sync.Map // reflect.Type to *shape
)

func shapeOf(t reflect.Type) *shape {
	if known, ok := shapes.Load(t); ok {
		return known.(*shape)
	}
	s := &shape{may: looksForBytes(t, map[reflect.Type]bool{}), bytes: isBytes(t), itself: itself(t), target: itself(reflect.PointerTo(t))}
	if s.may && t.Kind() == reflect.Struct {
		for _, f := range fieldsOf(t) {
			if f.may {
				s.fields = append(s.fields, f)
			}
		}
	}
	shapes.Store(t, s)
	return s
}

func itself(t reflect.Type) bool { return t.Implements(marshaler) || t.Implements(textMarshaler) }

// isBytes is encoding/json's own rule for what it writes as base64: a slice
// of bytes, where a byte does not write itself.
func isBytes(t reflect.Type) bool {
	return t.Kind() == reflect.Slice && t.Elem().Kind() == reflect.Uint8 && !itself(reflect.PointerTo(t.Elem()))
}

func looksForBytes(t reflect.Type, seen map[reflect.Type]bool) bool {
	if seen[t] || itself(t) {
		return false
	}
	seen[t] = true
	switch t.Kind() {
	case reflect.Interface:
		return true
	case reflect.Slice, reflect.Array, reflect.Pointer, reflect.Map:
		return isBytes(t) || looksForBytes(t.Elem(), seen)
	case reflect.Struct:
		for i := range t.NumField() {
			if looksForBytes(t.Field(i).Type, seen) {
				return true
			}
		}
	}
	return false
}

// fieldsOf are a struct type's members by encoding/json's rule: of two of
// one name the one less deep, then the one a tag names.
func fieldsOf(t reflect.Type) map[string]field {
	members := map[string]field{}
	within := map[reflect.Type]bool{} // a type that embeds a pointer to itself
	var read func(reflect.Type, []int)
	read = func(t reflect.Type, at []int) {
		if within[t] {
			return
		}
		within[t] = true
		defer delete(within, t)
		for i := range t.NumField() {
			f := t.Field(i)
			tag := f.Tag.Get("json")
			name := nameOf(tag)
			m := field{name, append(slices.Clip(at), i), name != "", looksForBytes(f.Type, map[reflect.Type]bool{})}
			inner := f.Type
			if inner.Kind() == reflect.Pointer {
				inner = inner.Elem()
			}
			embedded := f.Anonymous && inner.Kind() == reflect.Struct
			switch {
			case tag == "-":
			case embedded && !m.tagged:
				read(inner, m.index)
			case embedded || f.IsExported(): // named, one of a type not exported is a member too
				if !m.tagged {
					m.name = f.Name
				}
				if was, ok := members[m.name]; !ok || len(m.index) < len(was.index) ||
					len(m.index) == len(was.index) && m.tagged && !was.tagged {
					members[m.name] = m
				}
			}
		}
	}
	read(t, nil)
	return members
}

// nameOf is the name a json tag gives, by encoding/json's rule: none where
// it holds a rune that takes no part in one, a quote among them.
func nameOf(tag string) string {
	name, _, _ := strings.Cut(tag, ",")
	if strings.ContainsFunc(name, func(c rune) bool {
		return !unicode.IsLetter(c) && !unicode.IsDigit(c) && !strings.ContainsRune("!#$%&()*+-./:;<=>?@[]^_{|}~ ", c)
	}) {
		return ""
	}
	return name
}

// unpacker walks a value for the []byte in it. One deeper than the server
// takes is left to encoding/json, which refuses a cycle.
type unpacker struct{ depth int }

const deepest = 1000

// unpacked is v with each []byte in it a byteList, and whether it holds one:
// a copy where it does, made of lists and of maps by their keys' text.
func (w *unpacker) unpacked(v reflect.Value) (any, bool) {
	for v.Kind() == reflect.Interface {
		v = v.Elem()
	}
	switch v.Kind() {
	case reflect.Slice, reflect.Array, reflect.Pointer, reflect.Map, reflect.Struct:
	default:
		return nil, false
	}
	s := shapeOf(v.Type())
	if !s.may || s.itself || (s.target && v.CanAddr()) || w.depth >= deepest {
		return nil, false
	}
	// A struct's json field, most often, and most often of no []byte: asked
	// without reflect, which makes a copy of each value a map holds.
	if v.Kind() == reflect.Map && v.CanInterface() {
		if m, ok := v.Interface().(map[string]any); ok && !holdsOwn(m) {
			return nil, false
		}
	}
	w.depth++
	out, held := w.inside(v, s)
	if w.depth < deepest { // else given up, for the whole of it
		w.depth--
	}
	return out, held
}

func (w *unpacker) inside(v reflect.Value, s *shape) (any, bool) {
	switch v.Kind() {
	case reflect.Pointer:
		if v.IsNil() {
			return nil, false
		}
		return w.unpacked(v.Elem())
	case reflect.Map:
		var held map[string]any
		for it := v.MapRange(); it.Next(); {
			if x, ok := w.unpacked(it.Value()); ok {
				held = with(held, mapKey(it.Key()), x)
			}
		}
		return rewritten(v, held)
	case reflect.Struct:
		held := w.members(v, s)
		if len(held) > 0 && !v.CanInterface() {
			return under(held), true
		}
		return rewritten(v, held)
	}
	if s.bytes {
		return byteList(v.Bytes()), !v.IsNil()
	}
	var out []any
	for i := range v.Len() {
		if x, held := w.unpacked(v.Index(i)); held {
			if out == nil {
				out = make([]any, v.Len())
				for j := range out {
					out[j] = v.Index(j).Interface()
				}
			}
			out[i] = x
		}
	}
	return out, out != nil
}

// members are a struct's own, by name, where they hold a []byte.
func (w *unpacker) members(v reflect.Value, s *shape) map[string]any {
	var held map[string]any
	for _, f := range s.fields {
		// An embedded pointer that is nil gives none of its fields.
		if x, err := v.FieldByIndexErr(f.index); err == nil {
			if y, ok := w.unpacked(x); ok {
				held = with(held, f.name, y)
			}
		}
	}
	return held
}

// with is m with a member more, made at the first: most values hold none.
func with(m map[string]any, name string, v any) map[string]any {
	if m == nil {
		m = map[string]any{}
	}
	m[name] = v
	return m
}

// under are the members of a struct embedded under a name whose type is not
// exported: encoding/json writes it, and reflect hands it over to no one,
// so they are laid over what it was written as in the struct around it.
type under map[string]any

// rewritten is a map's or a struct's object as encoding/json writes it, the
// members named written instead as they are given.
func rewritten(v reflect.Value, held map[string]any) (any, bool) {
	if len(held) == 0 {
		return nil, false
	}
	at := v
	if v.CanAddr() {
		at = v.Addr()
	}
	raw, err := json.Marshal(at.Interface())
	if err != nil {
		return nil, false
	}
	return laid(raw, held)
}

// laid is an object encoding/json wrote with those of its members in held
// written as they are there.
func laid(raw []byte, held map[string]any) (any, bool) {
	var out map[string]json.RawMessage
	if err := json.Unmarshal(raw, &out); err != nil {
		return nil, false
	}
	obj := make(map[string]any, len(out))
	for k, x := range out {
		obj[k] = x
		y, ok := held[k]
		if u, is := y.(under); is {
			y, ok = laid(x, u)
		}
		if ok {
			obj[k] = y
		}
	}
	return obj, true
}

// mapKey is a map's key as encoding/json writes it.
func mapKey(k reflect.Value) string {
	if k.Kind() == reflect.String {
		return k.String()
	}
	if t, ok := k.Interface().(encoding.TextMarshaler); ok {
		b, _ := t.MarshalText()
		return string(b)
	}
	if k.CanUint() {
		return strconv.FormatUint(k.Uint(), 10)
	}
	return strconv.FormatInt(k.Int(), 10)
}

type f32 float32

func (f f32) MarshalJSON() ([]byte, error) { return appendF32(nil, float32(f)) }

type vec32 []float32

func (v vec32) MarshalJSON() ([]byte, error) {
	if v == nil {
		return []byte("null"), nil
	}
	out := make([]byte, 0, len(v)*12+2)
	out = append(out, '[')
	for i, f := range v {
		if i > 0 {
			out = append(out, ',')
		}
		var err error
		if out, err = appendF32(out, f); err != nil {
			return nil, err
		}
	}
	return append(out, ']'), nil
}

// appendF32 writes the shortest decimal that reads back as f. The server
// reads a number as an f64 and rounds that to an f32, and one f32 --
// 7.038531e-26 -- has a shortest text whose f64 lies exactly between it and
// the next f32 and rounds away: that one goes as its f64's text, which
// rounds back to it. encoding/json writes the shortest f32 text for every
// one, and that one landed on the server as its neighbour.
func appendF32(out []byte, f float32) ([]byte, error) {
	if math.IsNaN(float64(f)) || math.IsInf(float64(f), 0) {
		return nil, fmt.Errorf("fennecdb: %v is no number JSON can carry", f)
	}
	start := len(out)
	out = strconv.AppendFloat(out, float64(f), 'g', -1, 32)
	if back, err := strconv.ParseFloat(string(out[start:]), 64); err != nil || float32(back) != f {
		out = strconv.AppendFloat(out[:start], float64(f), 'g', -1, 64)
	}
	return out, nil
}
