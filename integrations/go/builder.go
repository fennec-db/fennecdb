package fennecdb

// The query builder: FennecQL text and its parameters from a chain of calls.
//
//	rows, err := db.From("docs").
//		Select("title").
//		Where("year", ">=", 2024).
//		Near("embed", vec, fennecdb.Ef(64)).
//		Limit(5).
//		Rows(ctx)
//
// It makes the text web/fennec.js's builder makes of the same chain, to the
// byte, and so do the Python and .NET builders: integrations/builder-golden.json
// holds the chains and what each must make, and every builder's tests run
// it. Every value goes in as a parameter; a name -- a collection, a field,
// a path into a json field -- cannot, so names are checked against
// FennecQL's own rule, and that check is the injection boundary.
//
// A *Builder is immutable: each call hands back a copy, so a base query can
// be kept and branched from, from several goroutines too. A step that is
// refused leaves its error on the copy, every later step passes it on, and
// the first one comes back from whatever ends the chain -- as the JS
// builder throws at the first.

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"math"
	"math/bits"
	"reflect"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"
	"unicode"
	"unicode/utf8"
)

// QueryError is a statement the builder refused before sending anything:
// a name that is not one, an operator it does not know, clauses that do
// not go together. Message is the JS builder's, word for word, but where it
// names an Opt, which is Go's own.
type QueryError struct{ Message string }

func (e *QueryError) Error() string { return "fennecdb: " + e.Message }

func refuse(format string, args ...any) error {
	return &QueryError{Message: fmt.Sprintf(format, args...)}
}

// MaxLookupDepth is how many lookups a chain holds; the engine refuses more.
const MaxLookupDepth = 8

// Operator names, the symbols and the words for them.
var ops = map[string]string{
	"=": "=", "eq": "=",
	"!=": "!=", "ne": "!=", "neq": "!=",
	"<": "<", "lt": "<",
	"<=": "<=", "lte": "<=", "le": "<=",
	">": ">", "gt": ">",
	">=": ">=", "gte": ">=", "ge": ">=",
	// like is SQL's pattern, % and _, as FennecQL reads the word; contains
	// finds the text anywhere, whatever the case.
	"~": "~", "contains": "~", "like": "like",
	"has": "has",
	"in":  "in",
}

// FennecQL's identifier: a Unicode letter or _, then letters, digits and _,
// as the lexer reads it -- JavaScript's \p{Alphabetic} and \p{N}, which
// holds the marks of Other_Alphabetic, a Devanagari vowel sign among them.
func identStart(r rune) bool {
	return r == '_' || unicode.IsLetter(r) || unicode.Is(unicode.Nl, r) || unicode.Is(unicode.Other_Alphabetic, r)
}

func isIdent(s string) bool {
	if s == "" || !utf8.ValidString(s) {
		return false
	}
	for i, r := range s {
		if !(identStart(r) || (i > 0 && unicode.IsNumber(r))) {
			return false
		}
	}
	return true
}

func ident(name, what string) (string, error) {
	if !isIdent(name) {
		return "", refuse("invalid %s name: %s", what, jsQuote(name))
	}
	return name, nil
}

// fieldPath is a field's name, or a path into a json field: meta.lang.
func fieldPath(name string) (string, error) {
	for _, p := range strings.Split(name, ".") {
		if !isIdent(p) {
			return "", refuse("invalid field name: %s", jsQuote(name))
		}
	}
	return name, nil
}

// jsQuote writes a name as JSON.stringify does, which the messages quote
// with: encoding/json would escape <, > and & and the line separators.
func jsQuote(s string) string {
	var b strings.Builder
	b.WriteByte('"')
	for _, r := range s {
		switch r {
		case '"':
			b.WriteString(`\"`)
		case '\\':
			b.WriteString(`\\`)
		case '\b':
			b.WriteString(`\b`)
		case '\f':
			b.WriteString(`\f`)
		case '\n':
			b.WriteString(`\n`)
		case '\r':
			b.WriteString(`\r`)
		case '\t':
			b.WriteString(`\t`)
		default:
			if r < 0x20 {
				fmt.Fprintf(&b, `\u%04x`, r)
			} else {
				b.WriteRune(r)
			}
		}
	}
	b.WriteByte('"')
	return b.String()
}

// What JavaScript's String.prototype.trim takes off, which the JS builder
// trims an aggregate with.
func jsSpace(r rune) bool {
	switch r {
	case '\t', '\n', '\v', '\f', '\r', ' ', 0xa0, 0x1680, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff:
		return true
	}
	return r >= 0x2000 && r <= 0x200a
}

func asciiIdent(s string) bool {
	if s == "" {
		return false
	}
	for i := 0; i < len(s); i++ {
		c := s[i]
		letter := c == '_' || (c|0x20 >= 'a' && c|0x20 <= 'z')
		if !(letter || (i > 0 && c >= '0' && c <= '9')) {
			return false
		}
	}
	return true
}

// asciiPath is a path of ASCII names, the one an aggregate's argument may be.
func asciiPath(s string) bool {
	for _, p := range strings.Split(s, ".") {
		if !asciiIdent(p) {
			return false
		}
	}
	return true
}

// asciiLower lowers ASCII letters alone: strings.ToLower folds the Kelvin
// sign onto k, where the JS builder's case-blind patterns do not.
func asciiLower(s string) string {
	b := []byte(s)
	for i, c := range b {
		if c >= 'A' && c <= 'Z' {
			b[i] = c | 0x20
		}
	}
	return string(b)
}

// column is a select item: a field, or an aggregate of one spelled as
// FennecQL spells it -- count(*), count(distinct user), sum(total), avg(f),
// min(f), max(f), first(f), last(f), a path where a field goes --
// answering under that name. Read by hand rather than by a case-blind
// pattern, which folds the Kelvin sign onto k where the JS builder's does
// not.
func column(name string) (string, bool, error) {
	s := strings.TrimFunc(name, jsSpace)
	if open := strings.IndexByte(s, '('); open > 0 && strings.HasSuffix(s, ")") {
		fn, arg := s[:open], s[open+1:len(s)-1]
		low := ""
		if asciiIdent(fn) && !strings.ContainsAny(fn, "_0123456789") {
			low = strings.ToLower(fn)
		}
		switch low {
		case "count":
			if arg == "" || arg == "*" {
				return "count(*)", true, nil
			}
			// count(distinct f), spaces as JavaScript's \s reads them.
			a := strings.TrimLeftFunc(arg, jsSpace)
			if len(a) > 8 && asciiLower(a[:8]) == "distinct" {
				rest := a[8:]
				r, _ := utf8.DecodeRuneInString(rest)
				if f := strings.TrimFunc(rest, jsSpace); jsSpace(r) && asciiPath(f) {
					return "count(distinct " + f + ")", true, nil
				}
			}
		case "sum", "avg", "min", "max", "first", "last":
			if asciiPath(arg) {
				return low + "(" + arg + ")", true, nil
			}
		}
	}
	p, err := fieldPath(name)
	return p, false, err
}

// aggregateCalls is what makes an expression an aggregate's: a call of one,
// any the engine has.
var aggregateCalls = []string{
	"count", "sum", "avg", "min", "max", "first", "last",
	"approx_count_distinct", "hll_accumulate", "hll_combine",
}

// callsAggregate is the JS builder's /\b(count|sum|...)\s*\(/i: a name
// after no ASCII word character, spaces, then a parenthesis.
func callsAggregate(sql string) bool {
	low := asciiLower(sql)
	word := func(c byte) bool {
		return c == '_' || (c >= '0' && c <= '9') || (c >= 'a' && c <= 'z')
	}
	for _, fn := range aggregateCalls {
		for from := 0; ; {
			i := strings.Index(low[from:], fn)
			if i < 0 {
				break
			}
			i += from
			from = i + 1
			if i > 0 && word(low[i-1]) {
				continue
			}
			if strings.HasPrefix(strings.TrimLeftFunc(low[i+len(fn):], jsSpace), "(") {
				return true
			}
		}
	}
	return false
}

// selectItem is a select-list item or a group key: a name or an
// aggregate's text, or an expression whose values are bound as it renders.
type selectItem struct {
	text string
	expr *Computed
}

// columns reads Select's and Group's arguments: a string, a Computed made
// by Expr, Bucket, CountDistinct, First or Last, or a slice of them.
func columns(list []any, key bool) ([]selectItem, bool, error) {
	var out []selectItem
	aggregate := false
	for _, c := range list {
		switch v := c.(type) {
		case string:
			var it selectItem
			var agg bool
			var err error
			if key {
				it.text, err = fieldPath(v)
			} else {
				it.text, agg, err = column(v)
			}
			if err != nil {
				return nil, false, err
			}
			out, aggregate = append(out, it), aggregate || agg
		case Computed:
			if v.err != nil {
				return nil, false, v.err
			}
			if v.kind != "expr" {
				return nil, false, refuse("inc() is a value to write, not a column")
			}
			out, aggregate = append(out, selectItem{expr: &v}), aggregate || callsAggregate(v.sql)
		default:
			return nil, false, refuse("invalid field name: %s", jsJSON(c))
		}
	}
	return out, aggregate, nil
}

// The fields a user may see, none of them, were every one.
var noField = refuse("select names the fields it answers, one at least: '*' is every one")

// flat takes a slice among Select's or Group's arguments for its items,
// as the JS builder's flat() does.
func flat(args []any) []any {
	var out []any
	for _, a := range args {
		switch v := a.(type) {
		case []string:
			for _, s := range v {
				out = append(out, s)
			}
		case []any:
			out = append(out, v...)
		default:
			out = append(out, a)
		}
	}
	return out
}

// render is the item as FennecQL, an expression's values bound.
func (it selectItem) render(bind *binder) (string, error) {
	if it.expr == nil {
		return it.text, nil
	}
	s, err := it.expr.render("select", bind, "")
	if err != nil {
		return "", err
	}
	if it.expr.name != "" {
		s += " as " + it.expr.name
	}
	return s, nil
}

func direction(dir string) (bool, error) {
	switch strings.ToLower(dir) {
	case "asc":
		return true, nil
	case "desc":
		return false, nil
	}
	return false, refuse("order direction must be 'asc' or 'desc': %s", dir)
}

// The collations the engine knows. The name is spliced into the text, so it
// is checked against the list rather than the name pattern.
func collation(name *string) (string, error) {
	if name == nil {
		return "", nil
	}
	if *name != "und" && *name != "tr" {
		return "", refuse("unknown collation: %s; there are 'und' and 'tr'", jsQuote(*name))
	}
	return *name, nil
}

// jsNumber is a number as JavaScript's String writes it, the text every
// other builder makes of it: 2500, 50.5, -10, 1e+21, 1e-7.
func jsNumber(f float64) string {
	if a := math.Abs(f); a != 0 && (a >= 1e21 || a < 1e-6) {
		s := strconv.FormatFloat(f, 'e', -1, 64)
		mant, exp, _ := strings.Cut(s, "e")
		return mant + "e" + exp[:1] + strings.TrimLeft(exp[1:], "0")
	}
	return strconv.FormatFloat(f, 'f', -1, 64)
}

// whole: a count, a whole number JavaScript holds exactly. Limit, Offset
// and a facet's Top go as parameters, so a page of any size or place is
// one text; ef, candidates, k and a snippet's words are written in, as
// FennecQL takes them.
func whole(n int, what string) (int, error) {
	if n < 0 || int64(n) > 1<<53-1 {
		return 0, refuse("%s must be a non-negative integer: %d", what, n)
	}
	return n, nil
}

// normalize is a value as it goes into the parameters: a time.Time as the
// text JavaScript's toISOString writes, which the JS builder sends a Date
// as -- UTC, to the millisecond -- inside lists and objects too.
func normalize(v any) any {
	switch v := v.(type) {
	case time.Time:
		return v.UTC().Format("2006-01-02T15:04:05.000Z")
	case []any:
		out := make([]any, len(v))
		for i, x := range v {
			out[i] = normalize(x)
		}
		return out
	case map[string]any:
		out := make(map[string]any, len(v))
		for k, x := range v {
			out[k] = normalize(x)
		}
		return out
	case Doc:
		out := make(map[string]any, len(v))
		for _, f := range v {
			out[f.Name] = normalize(f.Value)
		}
		return out
	}
	return v
}

// notText refuses, where a plain value goes, what is a part of the
// statement's text -- what Expr and Inc make, a condition, Ops -- and a
// Param inside a list or a json value, bound where a whole value stands:
// each went out as the {} its unexported fields marshal to. Every builder
// refuses them in these words (builder-golden.json).
func notText(v any) error {
	switch v := v.(type) {
	case *Parameter:
		if v != nil {
			return noValue("a param() inside a value")
		}
	case Computed:
		return v.noValue()
	case *Computed:
		if v != nil {
			return v.noValue()
		}
	case Cond:
		return v.noValue()
	case OpMap:
		return noValue("an Ops where a plain value goes")
	case []any:
		for _, x := range v {
			if err := notText(x); err != nil {
				return err
			}
		}
	case map[string]any:
		for _, x := range v {
			if err := notText(x); err != nil {
				return err
			}
		}
	case Doc:
		for _, f := range v {
			if err := notText(f.Value); err != nil {
				return err
			}
		}
	}
	return nil
}

func noValue(what string) error {
	return refuse("this object cannot be used as a fennecdb value (%s)", what)
}

// MarshalJSON refuses each where notText does not look -- a Param inside a
// typed slice or a struct, an Expr among the parameters of an Exec: it
// goes out by the builder, or not at all.
func (p *Parameter) MarshalJSON() ([]byte, error) { return nil, noValue("a param() inside a value") }
func (c Computed) MarshalJSON() ([]byte, error)   { return nil, c.noValue() }
func (c Cond) MarshalJSON() ([]byte, error)       { return nil, c.noValue() }
func (m OpMap) MarshalJSON() ([]byte, error)      { return nil, notText(m) }

func (c Computed) noValue() error {
	if c.err != nil {
		return c.err
	}
	if c.kind == "inc" {
		return noValue("an inc() where a plain value goes")
	}
	return noValue("an expr() where a plain value goes")
}

func (c Cond) noValue() error {
	if c.err != nil {
		return c.err
	}
	return noValue("a condition where a plain value goes")
}

// --------------------------------------------- one value in two places

// Parameter is what Param makes: one value bound once, whichever places
// of a statement use it.
type Parameter struct {
	value any
	err   error
}

// Param is one parameter, used wherever a value goes -- a condition, an
// in list's element, a document, Expr's and Raw's ?, Distance's point,
// Near's vector, Match's words -- and bound once, at its first place in
// the text, every later use writing that same $n. The same value given
// twice is two parameters, which a caller could let drift apart; the
// amount taken and the amount checked are one:
//
//	amount := fennecdb.Param(300)
//	db.From("accounts").
//		WhereCond(fennecdb.Fields("name", "ada", "balance", fennecdb.Ops("gte", amount))).
//		ToUpdate(fennecdb.D("balance", fennecdb.Expr("balance - ?", amount)), fennecdb.Require(1))
//	// set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1, [300 ada]
//
// A Param is a value, never an operator map; nil is null.
func Param(value any) *Parameter {
	if _, ok := value.(*Parameter); ok {
		return &Parameter{err: refuse("param() takes a value, not another param()")}
	}
	return &Parameter{value: value}
}

// valueOf is a value as the builder checks it: a Param's own.
func valueOf(v any) any {
	if p, ok := v.(*Parameter); ok && p != nil {
		return p.value
	}
	return v
}

// ------------------------------------------------------------ conditions

type node struct {
	t       string // and, or, not, null, in, sub, cmp, within, dist, raw
	items   []*node
	field   string
	op      string
	value   any
	values  []any
	negated bool
	sql     string
	params  []any
	query   *Builder // a sub's: in's inner query
}

// Cond is a condition: what Or, And, Not, Raw, Cmp and Fields make. A
// refused one carries its error to the step that takes it.
type Cond struct {
	n   *node
	err error
}

// OpMap is a field's operators, in the order given: Ops("gte", 2020,
// "lt", 2030). "not" takes another OpMap, or nil for "is not null".
type OpMap struct {
	pairs []any
}

// Ops is an operator map for Fields: names and values in turn. A Go map
// would lose the order, and the order is the text's.
func Ops(pairs ...any) OpMap { return OpMap{pairs: pairs} }

// Or joins conditions with or: one at least. Of none, or is false -- left
// out as an empty condition is, the list of teams of a user who has none
// answered every row.
func Or(conds ...Cond) Cond {
	if len(conds) == 0 {
		return Cond{err: refuse("`or` takes at least one condition")}
	}
	return junction("or", conds)
}

// And joins conditions with and: Where already ands, so this is only
// needed inside Or.
func And(conds ...Cond) Cond { return junction("and", conds) }

func junction(t string, conds []Cond) Cond {
	n := &node{t: t}
	for _, c := range conds {
		if c.err != nil {
			return Cond{err: c.err}
		}
		n.items = append(n.items, c.node())
	}
	return Cond{n: n}
}

// node is the condition's tree; the zero Cond is an empty and.
func (c Cond) node() *node {
	if c.n == nil {
		return &node{t: "and"}
	}
	return c.n
}

// Not negates a condition.
func Not(c Cond) Cond {
	if c.err != nil {
		return c
	}
	return Cond{n: &node{t: "not", items: []*node{c.node()}}}
}

// Raw is everything the builder cannot express (a function call): each ?
// is bound to the next parameter -- a literal ? goes in as one too. It is
// one condition, in parentheses beside another, and never a clause.
//
//	q.WhereCond(fennecdb.Raw("cosine(embed, ?) > ?", vec, 0.5))
func Raw(sql string, params ...any) Cond {
	return Cond{n: &node{t: "raw", sql: sql, params: params}}
}

// Cmp is one comparison, Where's three arguments as a condition: for Or.
func Cmp(field, op string, value any) Cond {
	o, ok := ops[op]
	if !ok {
		return Cond{err: refuse("unknown operator `%s`", op)}
	}
	f, err := fieldPath(field)
	if err != nil {
		return Cond{err: err}
	}
	if o == "in" {
		return inCond(f, value)
	}
	return cmp(f, o, value)
}

// Fields is the JS builder's object condition -- names and specs in turn,
// joined with and. A spec is a value (equality), nil (is null), an OpMap,
// or a map[string]any read as one in the order of its sorted keys.
//
//	fennecdb.Fields("year", fennecdb.Ops("gte", 2024), "tags", fennecdb.Ops("has", "rust"))
func Fields(pairs ...any) Cond {
	if len(pairs)%2 != 0 {
		return Cond{err: refuse("Fields takes names and specs in pairs")}
	}
	var items []*node
	for i := 0; i < len(pairs); i += 2 {
		name, ok := pairs[i].(string)
		if !ok {
			return Cond{err: refuse("invalid field name: %v", pairs[i])}
		}
		f, err := fieldPath(name)
		if err != nil {
			return Cond{err: err}
		}
		c := fieldCond(f, pairs[i+1])
		if c.err != nil {
			return c
		}
		items = append(items, c.n)
	}
	if len(items) == 1 {
		return Cond{n: items[0]}
	}
	return Cond{n: &node{t: "and", items: items}}
}

func fieldCond(field string, spec any) Cond {
	var pairs []any
	switch s := spec.(type) {
	case nil:
		return Cond{n: &node{t: "null", field: field}}
	case OpMap:
		pairs = s.pairs
	case map[string]any:
		keys := make([]string, 0, len(s))
		for k := range s {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			pairs = append(pairs, k, s[k])
		}
	default:
		return cmp(field, "=", spec)
	}
	if len(pairs)%2 != 0 {
		return Cond{err: refuse("Ops takes operators and values in pairs (field: %s)", field)}
	}
	var items []*node
	for i := 0; i < len(pairs); i += 2 {
		k := fmt.Sprint(pairs[i])
		v := pairs[i+1]
		var c Cond
		if k == "not" {
			if v == nil {
				c = Cond{n: &node{t: "null", field: field, negated: true}}
			} else if c = fieldCond(field, v); c.err == nil {
				c = Cond{n: &node{t: "not", items: []*node{c.n}}}
			}
		} else if k == "within" {
			// A point's: in the box [west, south, east, north].
			c = Cond{n: &node{t: "within", field: field, value: v}}
		} else if k == "distance" {
			c = distanceCond(field, v)
		} else if op, ok := ops[k]; !ok {
			return Cond{err: refuse("unknown operator `%s` (field: %s)", k, field)}
		} else if op == "in" {
			c = inCond(field, v)
		} else {
			c = cmp(field, op, v)
		}
		if c.err != nil {
			return c
		}
		items = append(items, c.n)
	}
	switch len(items) {
	case 0:
		return Cond{err: refuse("empty condition object (field: %s)", field)}
	case 1:
		return Cond{n: items[0]}
	}
	return Cond{n: &node{t: "and", items: items}}
}

// distanceCond is a point's distance, compared -- Ops("from", []float64{lon,
// lat}, "lte", 500) -- distance(loc, $1) <= $2, each comparison given its
// own.
func distanceCond(field string, spec any) Cond {
	var pairs []any
	switch s := spec.(type) {
	case OpMap:
		pairs = s.pairs
	case map[string]any:
		keys := make([]string, 0, len(s))
		for k := range s {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			pairs = append(pairs, k, s[k])
		}
	}
	var from any
	for i := 0; i+1 < len(pairs); i += 2 {
		if fmt.Sprint(pairs[i]) == "from" {
			from = pairs[i+1]
		}
	}
	// A Param's point is checked as its value, and bound as the Param.
	if rv := reflect.ValueOf(valueOf(from)); valueOf(from) == nil || (rv.Kind() != reflect.Slice && rv.Kind() != reflect.Array) {
		return Cond{err: refuse("distance takes { from: [lon, lat], <op>: metres } (field: %s)", field)}
	}
	var items []*node
	for i := 0; i+1 < len(pairs); i += 2 {
		k, v := fmt.Sprint(pairs[i]), pairs[i+1]
		if k == "from" {
			continue
		}
		op, ok := ops[k]
		if !ok || op == "in" || op == "has" || op == "~" || op == "like" || !isNumber(valueOf(v)) {
			return Cond{err: refuse("distance compares metres with lt, lte, gt, gte, eq or ne: %s (field: %s)", k, field)}
		}
		items = append(items, &node{t: "dist", field: field, op: op, value: v, values: []any{from}})
	}
	switch len(items) {
	case 0:
		return Cond{err: refuse("distance needs a comparison, as lte: metres (field: %s)", field)}
	case 1:
		return Cond{n: items[0]}
	}
	return Cond{n: &node{t: "and", items: items}}
}

// isNumber is whether v is an int, a uint or a float of any width.
func isNumber(v any) bool {
	switch reflect.ValueOf(v).Kind() {
	case reflect.Int, reflect.Int8, reflect.Int16, reflect.Int32, reflect.Int64,
		reflect.Uint, reflect.Uint8, reflect.Uint16, reflect.Uint32, reflect.Uint64,
		reflect.Float32, reflect.Float64:
		return true
	}
	return false
}

func inCond(field string, values any) Cond {
	// An inner query -- Ops("in", db.From("customers").Select("id").Where(...))
	// -- runs once, before the query around it, and its one column is the
	// list: customer in (get customers select id where ...).
	if q, ok := values.(*Builder); ok && q != nil {
		if q.err != nil {
			return Cond{err: q.err}
		}
		return Cond{n: &node{t: "sub", field: field, query: q}}
	}
	rv := reflect.ValueOf(values)
	if values == nil || (rv.Kind() != reflect.Slice && rv.Kind() != reflect.Array) {
		return Cond{err: refuse("`in` expects an array (field: %s)", field)}
	}
	if rv.Len() == 0 {
		return Cond{err: refuse("`in` does not accept an empty array (field: %s)", field)}
	}
	list := make([]any, rv.Len())
	for i := range list {
		list[i] = rv.Index(i).Interface()
	}
	return Cond{n: &node{t: "in", field: field, values: list}}
}

// = null and is null find the same rows in FennecQL; SQL's = null finds
// none, so the text says the one both read alike.
func cmp(field, op string, value any) Cond {
	if value == nil {
		switch op {
		case "=":
			return Cond{n: &node{t: "null", field: field}}
		case "!=":
			return Cond{n: &node{t: "null", field: field, negated: true}}
		}
		return Cond{err: refuse("`%s` cannot be used with null (field: %s)", op, field)}
	}
	return Cond{n: &node{t: "cmp", field: field, op: op, value: value}}
}

// prune flattens empty and single-child junctions before rendering: the
// parentheses depend on the child count, and rendering binds parameters.
func prune(c *node) *node {
	switch c.t {
	case "and", "or":
		var items []*node
		for _, x := range c.items {
			if p := prune(x); p != nil {
				items = append(items, p)
			}
		}
		switch len(items) {
		case 0:
			return nil
		case 1:
			return items[0]
		}
		return &node{t: c.t, items: items}
	case "not":
		if p := prune(c.items[0]); p != nil {
			return &node{t: "not", items: []*node{p}}
		}
		return nil
	}
	return c
}

// binder numbers a statement's parameters in the order its text holds
// them. A *Parameter takes its $n at its first use and keeps it, by its
// identity rather than its value: two Params of one value are two
// parameters, as the same value given twice is.
type binder struct {
	params []any
	once   map[*Parameter]string
	err    error // the first value that was refused, from whatever ends the chain
}

func newBinder() *binder { return &binder{params: []any{}} }

func (b *binder) bind(v any) string {
	if p, ok := v.(*Parameter); ok && p != nil {
		if p.err != nil {
			if b.err == nil {
				b.err = p.err
			}
			return "$0"
		}
		if at, ok := b.once[p]; ok {
			return at
		}
		b.params = append(b.params, b.value(p.value))
		at := fmt.Sprintf("$%d", len(b.params))
		if b.once == nil {
			b.once = map[*Parameter]string{}
		}
		b.once[p] = at
		return at
	}
	b.params = append(b.params, b.value(v))
	return fmt.Sprintf("$%d", len(b.params))
}

// value is v as it goes into the parameters, what is no value refused.
func (b *binder) value(v any) any {
	if err := notText(v); err != nil && b.err == nil {
		b.err = err
	}
	return normalize(v)
}

// out is a statement as its To... hands it back: refused where a Param in
// it was, so a text with a "$0" in it never leaves the builder.
func (b *binder) out(sql string, err error) (string, []any, error) {
	if err == nil {
		err = b.err
	}
	if err != nil {
		return "", nil, err
	}
	return sql, b.params, nil
}

func render(c *node, b *binder, parent string) (string, error) {
	switch c.t {
	case "and", "or":
		parts := make([]string, len(c.items))
		for i, x := range c.items {
			s, err := render(x, b, c.t)
			if err != nil {
				return "", err
			}
			parts[i] = s
		}
		s := strings.Join(parts, " "+c.t+" ")
		// and binds tighter than or: one inside the other needs parens.
		if parent != "" && parent != c.t {
			s = "(" + s + ")"
		}
		return s, nil
	case "not":
		s, err := render(c.items[0], b, "")
		return "not (" + s + ")", err
	case "null":
		if c.negated {
			return c.field + " is not null", nil
		}
		return c.field + " is null", nil
	case "in":
		parts := make([]string, len(c.values))
		for i, v := range c.values {
			parts[i] = b.bind(v)
		}
		return c.field + " in [" + strings.Join(parts, ", ") + "]", nil
	case "sub":
		// Its parameters numbered where its text stands, after those of
		// the query around it before it.
		s, err := c.query.inner(b)
		return c.field + " in (" + s + ")", err
	case "cmp":
		return c.field + " " + c.op + " " + b.bind(c.value), nil
	case "within":
		return "within(" + c.field + ", " + b.bind(c.value) + ")", nil
	case "dist":
		point := b.bind(c.values[0])
		return "distance(" + c.field + ", " + point + ") " + c.op + " " + b.bind(c.value), nil
	}
	pieces := strings.Split(c.sql, "?")
	var out strings.Builder
	for i, p := range pieces[:len(pieces)-1] {
		if i >= len(c.params) {
			return "", refuse("raw(): more `?` placeholders than parameters")
		}
		out.WriteString(p)
		out.WriteString(b.bind(c.params[i]))
	}
	if len(pieces)-1 != len(c.params) {
		return "", refuse("raw(): too many parameters given")
	}
	out.WriteString(pieces[len(pieces)-1])
	text := ended(out.String())
	// Beside another condition it is one of its own: an or in it, bare,
	// took the rows the other had left out -- `del docs where owner = $1 and
	// x = $2 or x = $3` took anybody's whose x is $3 -- and a clause in it is
	// refused where the parenthesis closes.
	if parent != "" {
		return "(" + text + ")", nil
	}
	return text, nil
}

// ended is a Raw's or an Expr's text, a comment at its end closed with its
// line: over what the builder writes after it, it took an update's Require,
// and the parenthesis a Raw stands in.
func ended(text string) string {
	if strings.Contains(text, "--") || strings.Contains(text, "#") {
		return text + "\n"
	}
	return text
}

// --------------------------------------------------------------- options

// Opt is an option of a builder step: Ef and Exact for Near, Fuzzy and
// Prefix for Match, K and Candidates for Fuse, Candidates for Rerank,
// Collate for Order and Sort, All for Update and Delete, IfAbsent for
// Insert, Require, Reason and Returning for every write, Pre, Post (or
// Tags) for Highlight, and Ellipsis beside them for Snippet, Top, Ranges
// and Disjunctive for Facet, Reason for Require, and On, ParentKey, Select,
// Group, Where, Required, Sort, Limit and Offset for Lookup. A step refuses
// one it does not take: Where or Limit among a Delete's or a Near's reads as
// if it chose the rows.
type Opt func(*opts)

// option is an Opt by its name, a bit each: a step's is the set it takes.
type option uint32

const (
	optEf option = 1 << iota
	optExact
	optFuzzy
	optPrefix
	optK
	optCandidates
	optPre
	optPost
	optTags
	optEllipsis
	optTop
	optRanges
	optDisjunctive
	optOn
	optParentKey
	optSelect
	optGroup
	optWhere
	optRequired
	optSort
	optCollate
	optLimit
	optOffset
	optIfAbsent
	optAll
	optRequire
	optReason
	optReturning
)

// optionNames are the options' names, in their bits' order.
var optionNames = [...]string{
	"Ef", "Exact", "Fuzzy", "Prefix", "K", "Candidates", "Pre", "Post", "Tags", "Ellipsis",
	"Top", "Ranges", "Disjunctive", "On", "ParentKey", "Select", "Group", "Where", "Required",
	"Sort", "Collate", "Limit", "Offset", "IfAbsent", "All", "Require", "Reason", "Returning",
}

// names are the options of a set, "Ef and Exact".
func (s option) names() string {
	var list []string
	for i, n := range optionNames {
		if s&(1<<i) != 0 {
			list = append(list, n)
		}
	}
	if len(list) == 1 {
		return list[0] + " alone"
	}
	return strings.Join(list[:len(list)-1], ", ") + " and " + list[len(list)-1]
}

// chained are the options that are steps of the chain too, and the step
// each is there.
var chained = map[option]string{
	optWhere: "Where or WhereCond", optSort: "Order", optLimit: "Limit", optOffset: "Offset",
	optSelect: "Select", optGroup: "Group", optRequire: "Require",
}

type opts struct {
	given                            option // the options given
	err                              error  // the first of them refused by one of its own
	ef, k, candidates, limit, offset *int
	exact, required, all, ifAbsent   bool
	fuzzy                            []int // Fuzzy's edits, none for the default
	fuzzySet, prefix                 bool
	collate                          *string
	on, parentKey                    []string
	parentSet                        bool
	sel, group                       []any
	selSet, groupSet                 bool
	where                            *Cond
	sort                             []sortOpt
	top                              *int
	require                          *int
	reason                           *string
	returning                        []string
	returningSet                     bool
	ranges                           []float64
	rangesSet, disjunctive           bool
	// A mark's tags and a snippet's ellipsis, and whether each was given:
	// held as any, as a value of Where is, so a tag that is not text is
	// refused by the JS builder's message rather than left to the compiler.
	pre, post, ellipsis          any
	preSet, postSet, ellipsisSet bool
}

type sortOpt struct {
	field, dir string
	collate    *string
}

// gather reads a step's options, held to those it takes. One Opt type
// serves every step, so the compiler takes any of them anywhere, and what
// went by was a filter: Delete(All(), Where(...)) deleted every row, and a
// Where among Near's options answered every owner's.
func gather(step string, takes option, list []Opt) (opts, error) {
	var o opts
	for _, f := range list {
		if f != nil {
			f(&o)
		}
	}
	if stray := o.given &^ takes; stray != 0 {
		stray &= -stray // the first of them
		name := optionNames[bits.TrailingZeros32(uint32(stray))]
		return o, refuse("%s takes %s, not %s%s", step, takes.names(), name, elsewhere(step, stray))
	}
	return o, o.err
}

// elsewhere is where an option step does not take goes instead: to the
// lookup itself from beside one of its Sort's, else to the chain, where the
// statement takes that step and it means the same. An insert and an upsert
// take none, an update and a delete the three that pick their rows, and a
// lookup's Require may have been its Required.
func elsewhere(step string, stray option) string {
	switch step {
	case "sort":
		if stray&optsOfLookup != 0 {
			return ": it is the lookup's own, beside Sort"
		}
		return ""
	case "insert", "insertNew", "upsert", "lookup":
		return ""
	case "update", "delete":
		stray &= optWhere | optSort | optLimit
	}
	if at, ok := chained[stray]; ok {
		return ": it is a step of the chain, " + at
	}
	return ""
}

const optsOfLookup = optOn | optParentKey | optSelect | optGroup | optWhere | optRequired | optSort | optLimit | optOffset

// opt is an Opt that sets what it sets, and that it was given.
func opt(name option, set func(*opts)) Opt {
	return func(o *opts) {
		o.given |= name
		set(o)
	}
}

func intp(n int) *int { return &n }

// The options, each named for the clause word it writes or the JS
// builder's option of that name.
func strp(s string) *string   { return &s }
func Ef(n int) Opt            { return opt(optEf, func(o *opts) { o.ef = intp(n) }) }
func Exact() Opt              { return opt(optExact, func(o *opts) { o.exact = true }) }
func K(n int) Opt             { return opt(optK, func(o *opts) { o.k = intp(n) }) }
func Candidates(n int) Opt    { return opt(optCandidates, func(o *opts) { o.candidates = intp(n) }) }
func Collate(name string) Opt { return opt(optCollate, func(o *opts) { o.collate = strp(name) }) }
func All() Opt                { return opt(optAll, func(o *opts) { o.all = true }) }
func Required() Opt           { return opt(optRequired, func(o *opts) { o.required = true }) }
func Limit(n int) Opt         { return opt(optLimit, func(o *opts) { o.limit = intp(n) }) }
func Offset(n int) Opt        { return opt(optOffset, func(o *opts) { o.offset = intp(n) }) }
func Top(n int) Opt           { return opt(optTop, func(o *opts) { o.top = intp(n) }) }

// Fuzzy is a Match's `fuzzy`: each word within the edits its length
// allows -- none under 5 characters, one up to 8, two from 9. Fuzzy() is
// the parser's default, 2 edits, written `fuzzy` alone; Fuzzy(n) is
// `fuzzy n`, n edits at most, 0 to 2. Variadic for the default: Go has no
// optional argument, and more than one number is refused, never dropped.
func Fuzzy(edits ...int) Opt {
	return opt(optFuzzy, func(o *opts) { o.fuzzy, o.fuzzySet = edits, true })
}

// Prefix is a Match's `prefix`: the last word matches the words it begins.
func Prefix() Opt { return opt(optPrefix, func(o *opts) { o.prefix = true }) }

// On names a Lookup's child field, or one for each part of a key over
// several fields: On("org", "order").
func On(fields ...string) Opt { return opt(optOn, func(o *opts) { o.on = fields }) }

// ParentKey names the parent's field a Lookup's child field equals, id
// unless given, or one for each of On's: ParentKey("org", "id").
func ParentKey(fields ...string) Opt {
	return opt(optParentKey, func(o *opts) { o.parentKey, o.parentSet = fields, true })
}

// Ranges makes a Facet count the rows in each range of numbers from one
// bound up to the next, every range in order, its value [from, to].
func Ranges(bounds ...float64) Opt {
	return opt(optRanges, func(o *opts) { o.ranges, o.rangesSet = bounds, true })
}

// Disjunctive makes a Facet count as if the filter's own conditions on its
// field were not there, so the other values a shopper could add are
// counted too.
func Disjunctive() Opt { return opt(optDisjunctive, func(o *opts) { o.disjunctive = true }) }

// Pre and Post are what Highlight and Snippet put before and after each
// mark, both or neither: given, the field answers as the marked text
// rather than the marks' offsets. Text, bound as a parameter.
func Pre(text any) Opt  { return opt(optPre, func(o *opts) { o.pre, o.preSet = text, true }) }
func Post(text any) Opt { return opt(optPost, func(o *opts) { o.post, o.postSet = text, true }) }

// Tags is Pre and Post at once.
func Tags(pre, post string) Opt {
	return opt(optTags, func(o *opts) { o.pre, o.preSet, o.post, o.postSet = pre, true, post, true })
}

// Ellipsis is what Snippet writes where its window leaves text out.
func Ellipsis(text any) Opt {
	return opt(optEllipsis, func(o *opts) { o.ellipsis, o.ellipsisSet = text, true })
}

// Select names a lookup's fields, one at least; "*" is every field. It may
// aggregate, as the query's own list does -- Select("count(*)",
// "sum(total)"), an Expr(...).As(name) -- each parent's children folded,
// one row a parent, or with Group one a group, ordered and paged a parent
// at a time; ungrouped, Sort, Limit and Offset pick the children folded.
func Select(cols ...any) Opt {
	return opt(optSelect, func(o *opts) { o.sel, o.selSet = cols, true })
}

// Group is a lookup's `group`, over an aggregating Select: a row a group
// of each parent's children.
func Group(keys ...any) Opt {
	return opt(optGroup, func(o *opts) { o.group, o.groupSet = keys, true })
}

// Where is a lookup's filter, over the looked-up collection; given again,
// it joins the one before with and, as the chain's Where does.
func Where(c Cond) Opt {
	return opt(optWhere, func(o *opts) {
		w := c
		if o.where != nil {
			w = And(*o.where, c)
		}
		o.where = &w
	})
}

// Sort adds a key to a lookup's order, as Order does to the query's.
func Sort(field, dir string, options ...Opt) Opt {
	own, err := gather("sort", optCollate, options)
	key := sortOpt{field, dir, own.collate}
	return opt(optSort, func(o *opts) {
		if o.err == nil {
			o.err = err
		}
		o.sort = append(o.sort, key)
	})
}

// ---------------------------------------------------------------- the query

// sortKey is one key of an order: a name, or an expression over the row
// whose values are bound where the order clause stands.
type sortKey struct {
	field   string
	expr    *Computed
	asc     bool
	collate string
}

func (k sortKey) render(bind *binder) (string, error) {
	s := k.field
	if k.expr != nil {
		var err error
		if s, err = k.expr.render("order", bind, ""); err != nil {
			return "", err
		}
	}
	if k.collate != "" {
		s += " collate " + k.collate
	}
	if k.asc {
		return s + " asc", nil
	}
	return s + " desc", nil
}

type lookupLevel struct {
	collection string
	on, parent []string
	project    []selectItem
	group      []selectItem
	cond       []*node
	required   bool
	order      []sortKey
	limit      int
	hasLimit   bool
	offset     int
}

// mark is a highlight (words < 0) or a snippet of words words.
type mark struct {
	field       string
	words       int
	pre, post   string
	tagged      bool
	ellipsis    string
	hasEllipsis bool
}

func (m mark) kind() string {
	if m.words < 0 {
		return "highlight"
	}
	return "snippet"
}

type facetClause struct {
	field       string
	top         int      // -1 when not given
	ranges      []string // each bound as JavaScript's String writes it
	disjunctive bool
}

type vectorClause struct {
	field  string
	vector any
	n      int // ef, or a rerank's candidates; -1 when not given
	exact  bool
}

// Builder is a query over one collection, made by Client.From or From.
type Builder struct {
	client     *Client
	err        error
	collection string
	project    []selectItem
	aggregate  bool
	group      []selectItem
	cond       []*node
	near       *vectorClause
	match      *matchClause
	rerank     *vectorClause
	fuse       *[2]int // k, candidates; -1 when not given
	// matchFirst is whether Match was called while no Near was there: a
	// fuse reads both ways, and the text keeps the chain's order.
	matchFirst bool
	order      []sortKey
	limit      int
	hasLimit   bool
	offset     int
	require    string // " require n", or none
	count      bool
	lookups    []lookupLevel
	marks      []mark
	facets     []facetClause
}

// From is the query builder over a collection, bound to no client: for its
// text alone (ToFennecQL).
func From(collection string) *Builder {
	b := &Builder{}
	b.collection, b.err = ident(collection, "collection")
	return b
}

// From is the query builder over a collection: chain Select, Where, Near,
// Order, Limit ... and end with Rows, First, Count, or a write -- Insert,
// Update, Delete.
func (c *Client) From(collection string) *Builder {
	b := From(collection)
	b.client = c
	return b
}

// step hands back a copy with change applied, or the copy holding the
// first error. The slices are clipped, so an append never reaches into
// another copy's.
func (b *Builder) step(change func(*Builder) error) *Builder {
	d := *b
	d.project = slices.Clip(d.project)
	d.cond = slices.Clip(d.cond)
	d.order = slices.Clip(d.order)
	d.lookups = slices.Clip(d.lookups)
	d.marks = slices.Clip(d.marks)
	d.facets = slices.Clip(d.facets)
	if d.err == nil {
		d.err = change(&d)
	}
	return &d
}

// Err is the first step that was refused, or nil.
func (b *Builder) Err() error { return b.err }

// Collection is the collection the query is over.
func (b *Builder) Collection() string { return b.collection }

// Select names the fields; none, or "*", is every field, and a slice that
// holds none is refused. Aggregates go in
// the same list as FennecQL spells them and answer under that name:
// Select("status", "count(*)", "sum(total)").Group("status"); an expression
// -- Expr, Bucket, CountDistinct, First, Last -- under the name its As
// gives it: Select("sym", Expr("sum(px * qty) / sum(qty)").As("vwap")).
// A column is a string or a Computed, or a slice of them.
func (b *Builder) Select(cols ...any) *Builder {
	return b.step(func(d *Builder) error {
		list := flat(cols)
		star := func(c any) bool { s, ok := c.(string); return ok && s == "*" }
		if len(cols) > 0 && len(list) == 0 {
			return noField
		}
		if len(list) == 0 || slices.ContainsFunc(list, star) {
			d.project, d.aggregate = nil, false
			return nil
		}
		project, aggregate, err := columns(list, false)
		if err != nil {
			return err
		}
		d.project, d.aggregate = project, aggregate
		return nil
	})
}

// Highlight is `highlight(field)` in the select list: where the terms
// Match found stand in the field's text, [start, end] pairs of UTF-16
// offsets -- or, given Pre and Post (Tags), the text with each mark
// between them, not escaped. It answers under `highlight(field)`, after
// the fields Select named; it needs Match.
//
//	db.From("docs").Select("title").Highlight("body", fennecdb.Tags("<mark>", "</mark>")).Match("body", text)
func (b *Builder) Highlight(field string, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		m := mark{words: -1}
		var err error
		if m.field, err = ident(field, "field"); err != nil {
			return err
		}
		o, err := gather("highlight", optPre|optPost|optTags, options)
		if err != nil {
			return err
		}
		if err := tags(&m, o, "highlight"); err != nil {
			return err
		}
		return d.mark(m)
	})
}

// Snippet is `snippet(field, words)`: the window of words words around the
// densest marks, {"marks": [[s, e], ...], "text": ...} -- or the marked
// text, given Pre and Post -- with Ellipsis where it leaves text out. It
// answers under `snippet(field)`; it needs Match.
func (b *Builder) Snippet(field string, words int, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		var m mark
		var err error
		if m.field, err = ident(field, "field"); err != nil {
			return err
		}
		if m.words, err = whole(words, "snippet words"); err != nil {
			return err
		}
		o, err := gather("snippet", optPre|optPost|optTags|optEllipsis, options)
		if err != nil {
			return err
		}
		if err := tags(&m, o, "snippet"); err != nil {
			return err
		}
		if m.words == 0 {
			return refuse("snippet shows at least one word")
		}
		if o.ellipsisSet {
			if m.ellipsis, err = text(o.ellipsis, "snippet ellipsis"); err != nil {
				return err
			}
			m.hasEllipsis = true
		}
		return d.mark(m)
	})
}

// mark adds one: each answers under its label, and a row holds a name once.
func (b *Builder) mark(m mark) error {
	for _, x := range b.marks {
		if x.kind() == m.kind() && x.field == m.field {
			return refuse("%s(%s) is asked twice", m.kind(), m.field)
		}
	}
	b.marks = append(b.marks, m)
	return nil
}

// tags reads a mark's Pre and Post: both or neither, each text.
func tags(m *mark, o opts, what string) (err error) {
	if !o.preSet && !o.postSet {
		return nil
	}
	if !o.preSet || !o.postSet {
		return refuse("%s takes both pre and post, or neither", what)
	}
	if m.pre, err = text(o.pre, what+" pre"); err != nil {
		return err
	}
	if m.post, err = text(o.post, what+" post"); err != nil {
		return err
	}
	m.tagged = true
	return nil
}

// text is a value that must be a string, refused as JSON.stringify writes
// it, which the JS builder's message quotes.
func text(v any, what string) (string, error) {
	s, ok := v.(string)
	if !ok {
		raw, err := json.Marshal(v)
		if err != nil {
			raw = []byte(fmt.Sprint(v))
		}
		return "", refuse("%s must be text: %s", what, raw)
	}
	return s, nil
}

// Facet is `facet field [top N]`: each value the field -- or a path into a
// json field -- holds over every row the query matches, not only the page,
// and how many rows hold it, most first; Top keeps the commonest. The
// counts come back beside the rows: Answer's Facets.
//
//	db.From("products").Match("title", "phone").Facet("brand", fennecdb.Top(10)).Facet("color").Limit(20)
func (b *Builder) Facet(field string, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		f := facetClause{top: -1}
		var err error
		if f.field, err = fieldPath(field); err != nil {
			return err
		}
		o, err := gather("facet", optTop|optRanges|optDisjunctive, options)
		if err != nil {
			return err
		}
		if o.top != nil {
			if f.top, err = whole(*o.top, "facet top"); err != nil {
				return err
			}
			if f.top == 0 {
				return refuse("facet %s top 0 answers nothing", f.field)
			}
		}
		for _, g := range d.facets {
			if g.field == f.field {
				return refuse("facet %s is asked twice", f.field)
			}
		}
		if o.rangesSet {
			// The engine's rule, refused before anything is sent.
			ok := f.top < 0 && len(o.ranges) >= 2
			for i, b := range o.ranges {
				ok = ok && !math.IsInf(b, 0) && !math.IsNaN(b) && (i == 0 || b > o.ranges[i-1])
				f.ranges = append(f.ranges, jsNumber(b))
			}
			if !ok {
				return refuse("facet %s ranges takes 2 to 10 001 numbers, each above the one before, and no top: every range answers, in order", f.field)
			}
		}
		f.disjunctive = o.disjunctive
		d.facets = append(d.facets, f)
		return nil
	})
}

// Group makes a row per distinct set of the keys' values, for a select
// list that aggregates. A key is a field or a path, a name the list gives a
// column with As, or an expression: Group("sym", Bucket("at", "1h")).
func (b *Builder) Group(keys ...any) *Builder {
	return b.step(func(d *Builder) (err error) {
		if d.group, _, err = columns(flat(keys), true); err != nil {
			return err
		}
		if len(d.group) == 0 {
			return refuse("group takes at least one key")
		}
		return nil
	})
}

// Where adds `field op value`; successive conditions join with and. The op
// is a symbol or its word: =, !=, <, <=, >, >=, ~, has, in (a slice, or an
// inner query selecting one column), or eq, ne, lt, gte, contains (~, the
// text anywhere whatever its case), like (SQL's pattern, % and _) ... A nil
// value with = or != is is null and is not null.
//
//	db.From("orders").Where("customer", "in", db.From("customers").Select("id").Where("country", "=", "TR"))
//	// get orders where customer in (get customers select id where country = $1)
func (b *Builder) Where(field, op string, value any) *Builder {
	return b.WhereCond(Cmp(field, op, value))
}

// WhereCond adds a condition that Or, And, Not, Raw or Fields made.
func (b *Builder) WhereCond(c Cond) *Builder {
	return b.step(func(d *Builder) error {
		if c.err != nil {
			return c.err
		}
		d.cond = append(d.cond, c.node())
		return nil
	})
}

// OrWhere joins everything conditioned so far to `field op value` with or.
func (b *Builder) OrWhere(field, op string, value any) *Builder {
	return b.OrWhereCond(Cmp(field, op, value))
}

// OrWhereCond joins everything conditioned so far to c with or.
func (b *Builder) OrWhereCond(c Cond) *Builder {
	return b.step(func(d *Builder) error {
		if c.err != nil {
			return c.err
		}
		if len(d.cond) == 0 {
			d.cond = []*node{c.node()}
			return nil
		}
		left := &node{t: "and", items: d.cond}
		d.cond = []*node{{t: "or", items: []*node{left, c.node()}}}
		return nil
	})
}

// Near is `near field $n [ef N] [exact]`: options Ef and Exact.
func (b *Builder) Near(field string, vector any, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		f, err := ident(field, "field")
		if err != nil {
			return err
		}
		o, err := gather("near", optEf|optExact, options)
		if err != nil {
			return err
		}
		v := &vectorClause{field: f, vector: vector, n: -1, exact: o.exact}
		if o.ef != nil {
			if v.n, err = whole(*o.ef, "ef"); err != nil {
				return err
			}
		}
		if d.match == nil {
			d.matchFirst = false
		}
		d.near = v
		return nil
	})
}

// A Match's field, its words, and how loosely it reads them: the most
// edits a word may take (-1 for none written), whether `fuzzy` goes alone
// (the default edits), and whether the last word is a prefix.
type matchClause struct {
	field      string
	query      any
	fuzzy      int
	fuzzyAlone bool
	prefix     bool
}

// Match is `match field $n [fuzzy [N]] [prefix]`: BM25 over a @text index.
// The words are text, or a Param holding it. Option Fuzzy() matches each
// word within the edits its length allows -- none under 5 characters, one
// up to 8, two from 9 -- Fuzzy(1) one at most; Prefix() matches the last
// word as the start of a word too, as a search box is typed into:
//
//	db.From("products").Match("title", input, fennecdb.Fuzzy(), fennecdb.Prefix()).Limit(10)
func (b *Builder) Match(field string, query any, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		f, err := ident(field, "field")
		if err != nil {
			return err
		}
		// query is an any so that a Param goes in; what it holds is text,
		// as the string it was typed before.
		if _, ok := valueOf(query).(string); !ok {
			return refuse("match takes its words as text: %s", jsJSON(valueOf(query)))
		}
		o, err := gather("match", optFuzzy|optPrefix, options)
		if err != nil {
			return err
		}
		m := &matchClause{field: f, query: query, fuzzy: -1, prefix: o.prefix}
		if o.fuzzySet {
			switch len(o.fuzzy) {
			case 0:
				m.fuzzyAlone = true
			case 1:
				if o.fuzzy[0] < 0 || o.fuzzy[0] > 2 {
					return refuse("fuzzy is true, false or 0 to 2 edits: %d", o.fuzzy[0])
				}
				m.fuzzy = o.fuzzy[0]
			default:
				return refuse("Fuzzy takes one number of edits, or none for the default: %v", o.fuzzy)
			}
		}
		if d.near == nil {
			d.matchFirst = true
		}
		d.match = m
		return nil
	})
}

// Fuse is `fuse [k N] [candidates N]`: with both Match and Near, ranks by
// both, a document scoring 1 / (k + rank) from each list it is on.
// Options K and Candidates. The two searches are written in the order they
// were first called: Match(...).Near(...).Fuse() is match ... near ... fuse.
func (b *Builder) Fuse(options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		o, err := gather("fuse", optK|optCandidates, options)
		if err != nil {
			return err
		}
		f := [2]int{-1, -1}
		if o.k != nil {
			if f[0], err = whole(*o.k, "k"); err != nil {
				return err
			}
		}
		if o.candidates != nil {
			if f[1], err = whole(*o.candidates, "candidates"); err != nil {
				return err
			}
		}
		d.fuse = &f
		return nil
	})
}

// Rerank is `rerank field $n [candidates N]`: reorders what Match found by
// exact distance, the vectors read out of the store. Option Candidates.
func (b *Builder) Rerank(field string, vector any, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		f, err := ident(field, "field")
		if err != nil {
			return err
		}
		o, err := gather("rerank", optCandidates, options)
		if err != nil {
			return err
		}
		v := &vectorClause{field: f, vector: vector, n: -1}
		if o.candidates != nil {
			if v.n, err = whole(*o.candidates, "candidates"); err != nil {
				return err
			}
		}
		d.rerank = v
		return nil
	})
}

// Lookup is `lookup name on child [= parent] ...`: each row's children,
// attached to it. On names the child's field (needed), ParentKey the
// parent's (id unless given), or each a field for each part of a key over
// several fields, `on (org, order) = (org, id)`; Select, Where, Sort, Limit
// and Offset bind to the looked-up collection, and Limit counts children
// per parent. Required drops a parent no child matches. Called again, it
// chains onto the collection the call before named.
func (b *Builder) Lookup(name string, options ...Opt) *Builder {
	return b.step(func(d *Builder) (err error) {
		o, err := gather("lookup", optsOfLookup, options)
		if err != nil {
			return err
		}
		if len(o.on) == 0 || o.on[0] == "" {
			return refuse("lookup needs `on`: the child field holding the key")
		}
		l := lookupLevel{required: o.required}
		if l.collection, err = ident(name, "collection"); err != nil {
			return err
		}
		for _, f := range o.on {
			if f, err = ident(f, "field"); err != nil {
				return err
			}
			l.on = append(l.on, f)
		}
		for _, f := range o.parentKey {
			if f, err = ident(f, "field"); err != nil {
				return err
			}
			l.parent = append(l.parent, f)
		}
		// One child field alone pairs with id unless named; several, each
		// with its own.
		if (len(l.on) > 1 || o.parentSet) && len(l.parent) != len(l.on) {
			return refuse("lookup pairs %d child fields with %d parent fields", len(l.on), len(l.parent))
		}
		aggregate := false
		star := func(c any) bool { s, ok := c.(string); return ok && s == "*" }
		if o.selSet && !slices.ContainsFunc(o.sel, star) {
			list := flat(o.sel)
			if len(list) == 0 {
				return noField
			}
			if l.project, aggregate, err = columns(list, false); err != nil {
				return err
			}
		}
		if o.groupSet {
			if l.group, _, err = columns(flat(o.group), true); err != nil {
				return err
			}
			if len(l.group) == 0 {
				return refuse("group takes at least one key")
			}
			// The engine refuses it too; failing here never sends a query.
			if !aggregate {
				keys := make([]string, len(l.group))
				for i, k := range l.group {
					keys[i] = k.text
					if k.expr != nil {
						keys[i] = k.expr.sql
					}
				}
				return refuse("group %s needs an aggregate in select: 'count(*)'", strings.Join(keys, ", "))
			}
		}
		// A level selects its children's fields, or aggregates of them.
		if !aggregate && slices.ContainsFunc(l.project, func(c selectItem) bool { return c.expr != nil }) {
			return refuse("a lookup selects its children's fields, or aggregates of them")
		}
		if o.where != nil {
			if o.where.err != nil {
				return o.where.err
			}
			l.cond = []*node{o.where.node()}
		}
		for _, s := range o.sort {
			// Over groups a key may name an aggregate of the list.
			k, err := sortKeyOf(s.field, s.dir, s.collate, true)
			if err != nil {
				return err
			}
			l.order = append(l.order, k)
		}
		if o.limit != nil {
			if l.limit, err = whole(*o.limit, "limit"); err != nil {
				return err
			}
			l.hasLimit = true
		}
		if o.offset != nil {
			if l.offset, err = whole(*o.offset, "offset"); err != nil {
				return err
			}
		}
		d.lookups = append(d.lookups, l)
		return nil
	})
}

// sortKeyOf is a key of Order, or of a lookup's Sort: a name, or for
// Order an expression over the row -- Expr, Distance -- which a lookup's
// level takes none of, as the JS builder's takes none.
func sortKeyOf(field any, dir string, collate *string, aggregates bool) (sortKey, error) {
	var k sortKey
	var err error
	switch f := field.(type) {
	case string:
		if aggregates {
			// Over groups a key may be an aggregate of the list, by its name.
			k.field, _, err = column(f)
		} else {
			k.field, err = fieldPath(f)
		}
	case Computed:
		k.expr, err = orderExpr(f)
	case *Computed:
		if f == nil {
			return k, refuse("invalid field name: null")
		}
		k.expr, err = orderExpr(*f)
	default:
		err = refuse("invalid field name: %s", jsJSON(field))
	}
	if err != nil {
		return k, err
	}
	if k.asc, err = direction(dir); err != nil {
		return k, err
	}
	k.collate, err = collation(collate)
	return k, err
}

// orderExpr is an expression as an order key: one named with As is
// refused, as an order clause names no column.
func orderExpr(c Computed) (*Computed, error) {
	if c.err != nil {
		return nil, c.err
	}
	if c.kind != "expr" {
		return nil, refuse("inc() is a value to write, not a column")
	}
	if c.name != "" {
		return nil, refuse("an order key is an expression or a name: order by %s itself, without as", c.name)
	}
	return &c, nil
}

// Order adds a key: when the keys before it tie, it decides, and rows tied
// on every key go in id order. A key is a field, a name the select list
// gives a column, or an expression over the row, its values bound where
// the order stands -- Order(fennecdb.Expr("n * 2"), "desc"),
// Order(fennecdb.Distance("loc", point), "asc"). The direction is "asc" or
// "desc"; Collate("tr") puts text in Turkish order, "und" in Unicode's
// root order.
func (b *Builder) Order(field any, dir string, options ...Opt) *Builder {
	return b.step(func(d *Builder) error {
		o, err := gather("order", optCollate, options)
		if err != nil {
			return err
		}
		k, err := sortKeyOf(field, dir, o.collate, true)
		d.order = append(d.order, k)
		return err
	})
}

// Limit is how many rows come back.
func (b *Builder) Limit(n int) *Builder {
	return b.step(func(d *Builder) (err error) {
		d.limit, err = whole(n, "limit")
		d.hasLimit = true
		return err
	})
}

// Offset is how many rows are passed over first.
func (b *Builder) Offset(n int) *Builder {
	return b.step(func(d *Builder) (err error) {
		d.offset, err = whole(n, "offset")
		return err
	})
}

// Require is `require n` on a read: the rows it answers, after Limit, must
// number n, or it is refused (412, CodeUnmet) and the batch it is in put
// back, as a write's Require option is -- a checkout's guard on a read,
// From("products").Where(...).Require(1). Reason among its options says
// why in the refusal, require n else '<reason>': the *Error's Reason --
// From("accounts").Where("id", "=", id).Require(1, Reason("no such account")).
func (b *Builder) Require(n int, options ...Opt) *Builder {
	return b.step(func(d *Builder) (err error) {
		o, err := gather("require", optReason, options)
		if err != nil {
			return err
		}
		o.require = &n
		d.require, err = requireClause(o)
		return err
	})
}

// ToFennecQL is the statement and its parameters, as they would be sent.
func (b *Builder) ToFennecQL() (string, []any, error) {
	bind := newBinder()
	return bind.out(b.text(bind))
}

// inner is the text as the inner query of an in, its values bound by the
// binder of the query around it.
func (b *Builder) inner(bind *binder) (string, error) {
	if b.err != nil {
		return "", b.err
	}
	// One column is the list; the engine refuses the rest too.
	if len(b.project) != 1 || b.count || len(b.lookups) > 0 || len(b.marks) > 0 || len(b.facets) > 0 {
		return "", refuse("an inner query of `in` selects exactly one column: from('%s').select('id')", b.collection)
	}
	if b.require != "" {
		return "", refuse("an inner query of `in` takes no require: the query around it does")
	}
	return b.text(bind)
}

func (b *Builder) text(bind *binder) (string, error) {
	if b.err != nil {
		return "", b.err
	}
	// The engine refuses each of these too; failing here sends nothing.
	if len(b.group) > 0 && !b.aggregate {
		keys := make([]string, len(b.group))
		for i, k := range b.group {
			keys[i] = k.text
			if k.expr != nil {
				keys[i] = k.expr.sql
			}
		}
		return "", refuse("group %s needs an aggregate in select: 'count(*)'", strings.Join(keys, ", "))
	}
	if b.aggregate {
		clash := ""
		switch {
		case b.near != nil:
			clash = "near"
		// Ungrouped, Order, Limit and Offset pick the rows folded; a
		// lookup hangs off the groups, keyed by a column. Beside them
		// Match is a filter: the rows it finds are folded.
		case b.count && len(b.group) == 0:
			clash = "count"
		}
		if clash != "" {
			return "", refuse("aggregates cannot be combined with %s", clash)
		}
		if len(b.group) == 0 && b.require != "" {
			return "", refuse("require counts the rows a query answers, and an aggregate answers one")
		}
	}
	if len(b.marks) > 0 {
		what := b.marks[0].kind()
		if b.match == nil {
			return "", refuse("%s needs match: it marks the terms match found", what)
		}
		if b.aggregate {
			return "", refuse("%s marks a row's text; aggregates answer groups", what)
		}
	}
	if len(b.facets) > 0 {
		if b.near != nil {
			return "", refuse("facet counts the rows a filter or match selects, and near ranks every row: ask the facets without near")
		}
		if b.aggregate {
			return "", refuse("facet cannot be combined with aggregates: group counts by value")
		}
	}
	if b.rerank != nil && b.match == nil {
		return "", refuse("rerank needs match: it reorders what match found")
	}
	if b.match != nil && b.near != nil && b.fuse == nil {
		return "", refuse("match and near cannot be combined: both order the result; fuse() ranks by both")
	}
	if b.fuse != nil && (b.match == nil || b.near == nil) {
		return "", refuse("fuse combines match and near: the query needs both")
	}
	if b.fuse != nil && b.rerank != nil {
		return "", refuse("fuse and rerank are two ways to use a vector with match: pick one")
	}
	if len(b.lookups) > 0 {
		clash := ""
		switch {
		case b.near != nil:
			clash = "near"
		case b.match != nil:
			clash = "match"
		case b.rerank != nil:
			clash = "rerank"
		}
		if clash != "" {
			return "", refuse("lookup cannot be combined with %s", clash)
		}
		if b.count && !b.lookups[0].required {
			return "", refuse("count cannot be used with lookup unless it is required: there is nothing to attach children to")
		}
		if len(b.lookups) > MaxLookupDepth {
			return "", refuse("lookup chained too deep: at most %d levels", MaxLookupDepth)
		}
		seen := []string{b.collection}
		for _, l := range b.lookups {
			if slices.Contains(seen, l.collection) {
				return "", refuse("%s cannot look itself up: both sides would answer to the same name", l.collection)
			}
			seen = append(seen, l.collection)
		}
	}
	if b.count {
		// Beside Count, Match is a filter: it counts the rows it finds.
		extra := b.extraClause(false, true)
		if extra == "" && b.require != "" {
			extra = "require"
		}
		if extra != "" {
			return "", refuse("count cannot be used with `%s`", extra)
		}
	}
	var sql strings.Builder
	sql.WriteString("get " + b.collection)
	// The marks go after the fields Select named, or after every field, and
	// are bound first, as the JS builder binds them; the list's values next,
	// before the where's, which come after them in the text.
	marks := make([]string, len(b.marks))
	for i, m := range b.marks {
		s := m.kind() + "(" + m.field
		if m.words >= 0 {
			s += fmt.Sprintf(", %d", m.words)
		}
		// A snippet's tags come after its ellipsis, so tags alone bind ''.
		if m.hasEllipsis || (m.words >= 0 && m.tagged) {
			s += ", " + bind.bind(m.ellipsis)
		}
		if m.tagged {
			s += ", " + bind.bind(m.pre) + ", " + bind.bind(m.post)
		}
		marks[i] = s + ")"
	}
	items := make([]string, len(b.project))
	for i, c := range b.project {
		s, err := c.render(bind)
		if err != nil {
			return "", err
		}
		items[i] = s
	}
	if len(items) == 0 && len(marks) > 0 {
		items = []string{"*"}
	}
	items = append(items, marks...)
	if len(items) > 0 {
		sql.WriteString(" select " + strings.Join(items, ", "))
	}
	where, err := whereOf(b.cond, bind)
	if err != nil {
		return "", err
	}
	if where != "" {
		sql.WriteString(" where " + where)
	}
	if len(b.group) > 0 {
		keys := make([]string, len(b.group))
		for i, k := range b.group {
			if keys[i], err = k.render(bind); err != nil {
				return "", err
			}
		}
		sql.WriteString(" group " + strings.Join(keys, ", "))
	}
	near := func() {
		n := b.near
		sql.WriteString(" near " + n.field + " " + bind.bind(n.vector))
		if n.n >= 0 {
			fmt.Fprintf(&sql, " ef %d", n.n)
		}
		if n.exact {
			sql.WriteString(" exact")
		}
	}
	// Near before Match unless Match was called first: a fuse reads both
	// ways, and the text keeps the chain's order.
	matchFirst := b.match != nil && b.matchFirst
	if b.near != nil && !matchFirst {
		near()
	}
	if m := b.match; m != nil {
		sql.WriteString(" match " + m.field + " " + bind.bind(m.query))
		// The default edits are `fuzzy` alone; a number is written.
		if m.fuzzyAlone {
			sql.WriteString(" fuzzy")
		} else if m.fuzzy >= 0 {
			fmt.Fprintf(&sql, " fuzzy %d", m.fuzzy)
		}
		if m.prefix {
			sql.WriteString(" prefix")
		}
	}
	if b.near != nil && matchFirst {
		near()
	}
	if r := b.rerank; r != nil {
		sql.WriteString(" rerank " + r.field + " " + bind.bind(r.vector))
		if r.n >= 0 {
			fmt.Fprintf(&sql, " candidates %d", r.n)
		}
	}
	if f := b.fuse; f != nil {
		sql.WriteString(" fuse")
		if f[0] >= 0 {
			fmt.Fprintf(&sql, " k %d", f[0])
		}
		if f[1] >= 0 {
			fmt.Fprintf(&sql, " candidates %d", f[1])
		}
	}
	if err := writeOrder(&sql, b.order, bind); err != nil {
		return "", err
	}
	if b.hasLimit {
		sql.WriteString(" limit " + bind.bind(b.limit))
	}
	if b.offset > 0 {
		sql.WriteString(" offset " + bind.bind(b.offset))
	}
	// Before a lookup, whose clauses are the children's.
	sql.WriteString(b.require)
	if b.count {
		sql.WriteString(" count")
	}
	for i, f := range b.facets {
		if i == 0 {
			sql.WriteString(" facet ")
		} else {
			sql.WriteString(", ")
		}
		sql.WriteString(f.field)
		if f.top >= 0 {
			sql.WriteString(" top " + bind.bind(f.top))
		}
		if f.ranges != nil {
			sql.WriteString(" ranges [" + strings.Join(f.ranges, ", ") + "]")
		}
		if f.disjunctive {
			sql.WriteString(" disjunctive")
		}
	}
	// Terminal, so every clause after it is the child's -- and last, so its
	// parameters come after the parent's.
	side := func(names []string) string {
		if len(names) > 1 {
			return "(" + strings.Join(names, ", ") + ")"
		}
		return names[0]
	}
	for _, l := range b.lookups {
		sql.WriteString(" lookup " + l.collection + " on " + side(l.on))
		if len(l.parent) > 0 {
			sql.WriteString(" = " + side(l.parent))
		}
		if l.required {
			sql.WriteString(" required")
		}
		if len(l.project) > 0 {
			items := make([]string, len(l.project))
			for i, c := range l.project {
				if items[i], err = c.render(bind); err != nil {
					return "", err
				}
			}
			sql.WriteString(" select " + strings.Join(items, ", "))
		}
		where, err := whereOf(l.cond, bind)
		if err != nil {
			return "", err
		}
		if where != "" {
			sql.WriteString(" where " + where)
		}
		if len(l.group) > 0 {
			keys := make([]string, len(l.group))
			for i, k := range l.group {
				if keys[i], err = k.render(bind); err != nil {
					return "", err
				}
			}
			sql.WriteString(" group " + strings.Join(keys, ", "))
		}
		if err := writeOrder(&sql, l.order, bind); err != nil {
			return "", err
		}
		if l.hasLimit {
			sql.WriteString(" limit " + bind.bind(l.limit))
		}
		if l.offset > 0 {
			sql.WriteString(" offset " + bind.bind(l.offset))
		}
	}
	return sql.String(), nil
}

func writeOrder(sql *strings.Builder, keys []sortKey, bind *binder) error {
	for i, k := range keys {
		if i == 0 {
			sql.WriteString(" order ")
		} else {
			sql.WriteString(", ")
		}
		s, err := k.render(bind)
		if err != nil {
			return err
		}
		sql.WriteString(s)
	}
	return nil
}

func whereOf(cond []*node, bind *binder) (string, error) {
	root := prune(&node{t: "and", items: cond})
	if root == nil {
		return "", nil
	}
	return render(root, bind, "")
}

func (b *Builder) extraClause(picks, counts bool) string {
	switch {
	case b.near != nil:
		return "near"
	case b.match != nil && !counts:
		return "match"
	case b.rerank != nil:
		return "rerank"
	case len(b.order) > 0 && !picks:
		return "order"
	case b.hasLimit && !picks:
		return "limit"
	case b.offset > 0:
		return "offset"
	case len(b.project) > 0:
		return "select"
	}
	return ""
}

// Near, Offset, Select mean something only to a read; dropped from a
// write, Offset(1).Delete would delete from the first row. Order and Limit
// pick the rows an update or a delete writes.
func (b *Builder) assertPlain(verb string) error {
	if b.err != nil {
		return b.err
	}
	if b.require != "" {
		return refuse("%s takes require as its option: %s(..., { require: n })", verb, verb)
	}
	if extra := b.extraClause(verb == "update" || verb == "delete", false); extra != "" {
		return refuse("%s cannot be used with `%s`", verb, extra)
	}
	if len(b.lookups) > 0 {
		return refuse("%s cannot be used with `lookup`", verb)
	}
	if len(b.facets) > 0 {
		return refuse("%s cannot be used with `facet`", verb)
	}
	if (verb == "insert" || verb == "upsert") && len(b.cond) > 0 {
		return refuse("%s cannot be used with `where`", verb)
	}
	return nil
}

// An update or delete of every row is too easy to do by accident and
// cannot be undone: it has to be asked for, with All.
func (b *Builder) requireFilter(verb string, o opts, bind *binder) (string, error) {
	where, err := whereOf(b.cond, bind)
	if err != nil || where != "" {
		return " where " + where, err
	}
	if o.all || b.hasLimit {
		return "", nil
	}
	return "", refuse("an unfiltered %s covers the whole collection; if you mean it, %s({ all: true })", verb, verb)
}

// pick is an update's or a delete's " order ... limit $n returning ...":
// the rows it picks, and whether it answers them.
func (b *Builder) pick(o opts, bind *binder) (string, error) {
	var sql strings.Builder
	if err := writeOrder(&sql, b.order, bind); err != nil {
		return "", err
	}
	if b.hasLimit {
		sql.WriteString(" limit " + bind.bind(b.limit))
	}
	returning, err := returningClause(o)
	return sql.String() + returning, err
}

// returningClause is " returning ..." for Returning: "*" every field, or
// the fields named, each a field or a path -- a write's rows answered.
func returningClause(o opts) (string, error) {
	if !o.returningSet {
		return "", nil
	}
	if len(o.returning) == 0 {
		return "", refuse("returning names the fields it answers, or * for every one")
	}
	for _, f := range o.returning {
		if f == "*" {
			if len(o.returning) > 1 {
				return "", refuse("returning * answers every field: it takes no other")
			}
			return " returning *", nil
		}
	}
	var sql strings.Builder
	for i, f := range o.returning {
		p, err := fieldPath(f)
		if err != nil {
			return "", err
		}
		if i == 0 {
			sql.WriteString(" returning ")
		} else {
			sql.WriteString(", ")
		}
		sql.WriteString(p)
	}
	return sql.String(), nil
}

// Doc is a document whose fields keep the order given, which is the
// statement's: D("title", "Dunes", "year", 2021). A map[string]any is a
// document too, its fields in sorted order, and a struct one in the order
// encoding/json writes it.
type Doc []DocField

// DocField is one field of a Doc.
type DocField struct {
	Name  string
	Value any
}

// D is a Doc of names and values in turn.
func D(pairs ...any) Doc {
	d := make(Doc, 0, len(pairs)/2)
	for i := 0; i+1 < len(pairs); i += 2 {
		d = append(d, DocField{fmt.Sprint(pairs[i]), pairs[i+1]})
	}
	if len(pairs)%2 != 0 {
		d = append(d, DocField{fmt.Sprint(pairs[len(pairs)-1]), missing{}})
	}
	return d
}

// missing is the value of a name D was given none for: refused when written.
type missing struct{}

func docOf(doc any) (Doc, error) {
	switch d := doc.(type) {
	case Doc:
		for _, f := range d {
			if _, ok := f.Value.(missing); ok {
				return nil, refuse("D takes names and values in pairs: %s has none", jsQuote(f.Name))
			}
		}
		return d, nil
	case map[string]any:
		keys := make([]string, 0, len(d))
		for k := range d {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		out := make(Doc, len(keys))
		for i, k := range keys {
			out[i] = DocField{k, d[k]}
		}
		return out, nil
	}
	rv := reflect.ValueOf(doc)
	for rv.Kind() == reflect.Pointer && !rv.IsNil() {
		rv = rv.Elem()
	}
	if rv.Kind() != reflect.Struct {
		return nil, refuse("expected a document object")
	}
	return structDoc(doc)
}

// structDoc reads a struct as encoding/json writes it -- its tags, its
// omitempty -- keeping the order, and the numbers as written; a []byte in
// it is the list of its numbers.
func structDoc(v any) (Doc, error) {
	raw, err := json.Marshal(v)
	if err != nil {
		return nil, err
	}
	return docOfStruct(raw, v)
}

// docOfStruct is structDoc's Doc of what encoding/json wrote of v.
func docOfStruct(raw []byte, v any) (Doc, error) {
	d, err := docFromJSON(raw)
	if err != nil {
		return nil, err
	}
	rv := reflect.ValueOf(v)
	for rv.Kind() == reflect.Pointer {
		rv = rv.Elem()
	}
	if s := shapeOf(rv.Type()); s.may && !s.itself && !(s.target && rv.CanAddr()) {
		held := new(unpacker).members(rv, s)
		for i, f := range d {
			x, ok := held[f.Name]
			if u, is := x.(under); is {
				// Read back as it was written, its numbers' digits kept.
				if raw, err = json.Marshal(f.Value); err != nil {
					return nil, err
				}
				x, ok = laid(raw, u)
			}
			if ok {
				d[i].Value = x
			}
		}
	}
	return d, nil
}

// docFromJSON reads a JSON object into a Doc, its keys in the order
// written and its numbers as they were.
func docFromJSON(raw []byte) (Doc, error) {
	dec := json.NewDecoder(strings.NewReader(string(raw)))
	dec.UseNumber()
	if _, err := dec.Token(); err != nil {
		return nil, err
	}
	var d Doc
	for dec.More() {
		k, err := dec.Token()
		if err != nil {
			return nil, err
		}
		var val any
		if err := dec.Decode(&val); err != nil {
			return nil, err
		}
		d = append(d, DocField{k.(string), val})
	}
	return d, nil
}

// Computed is a value worked out over a row: what Inc and Expr make for a
// write, and what Expr, Bucket, CountDistinct, First and Last make for
// Select or Group, rendered as FennecQL with its values as parameters.
type Computed struct {
	kind   string
	by     any
	sql    string
	params []any
	name   string
	err    error
}

// As is the name the column answers under: select ... as name.
func (c Computed) As(name string) Computed {
	if c.err == nil {
		c.name, c.err = ident(name, "column")
	}
	return c
}

// Inc is a field plus by in an update, counting from 0 where it is null --
// D("n", fennecdb.Inc(1)) is n: coalesce(n, 0) + $1 -- worked out under the
// server's write lock, so increments from many clients all land.
func Inc(by any) Computed {
	if !finiteNumber(by) {
		return Computed{err: refuse("inc() takes a number: %s", jsJSON(by))}
	}
	return Computed{kind: "inc", by: by}
}

// Expr is a value as a FennecQL expression over the row it is written into,
// each ? bound to the next parameter: Expr("now()"), Expr("price * ?", 1.2).
//
// The text is trusted FennecQL, written into the statement as it is: the
// code's own, never a value from a user, which goes in as a ?'s parameter.
// Names and this text are where an injection would get through.
func Expr(sql string, params ...any) Computed {
	return Computed{kind: "expr", sql: sql, params: params}
}

// What Bucket takes -- 15m, 1h, 1d, 1w, 3mo, 1y -- written into the text
// as a literal, since it is a part of the statement's shape.
var interval = regexp.MustCompile(`^[1-9][0-9]*(ms|s|m|h|d|w|mo|y)$`)

// Bucket is the start of the interval a timestamp falls in -- "15m", "1h",
// "1d", "1w" (from a Monday), "1mo", "1y", in UTC -- for Select or Group:
//
//	db.From("ticks").Select(fennecdb.Bucket("at", "1m").As("minute"), "count(*)").Group("minute")
//
// Given a zone -- an IANA name, "Europe/Istanbul", or an offset, "+03:00"
// -- by its clock: a day from local midnight, 23 or 25 hours where it
// changes to or from daylight time. The zone goes as a parameter.
func Bucket(field, every string, zone ...string) Computed {
	if !interval.MatchString(every) {
		return Computed{err: refuse("bucket() takes an interval such as '15m', '1h', '1d', '1w' or '1mo': %s", jsQuote(every))}
	}
	f, err := fieldPath(field)
	if len(zone) == 0 {
		return Computed{kind: "expr", sql: "bucket(" + f + ", " + every + ")", err: err}
	}
	if len(zone) > 1 || zone[0] == "" {
		return Computed{err: refuse("bucket() takes a zone's name, such as 'Europe/Istanbul', or an offset, such as '+03:00': %s", jsQuote(strings.Join(zone, ",")))}
	}
	return Computed{kind: "expr", sql: "bucket(" + f + ", " + every + ", ?)", params: []any{zone[0]}, err: err}
}

// CountDistinct is count(distinct field): how many distinct values the
// rows hold.
func CountDistinct(field string) Computed {
	f, err := fieldPath(field)
	return Computed{kind: "expr", sql: "count(distinct " + f + ")", err: err}
}

// Distance is distance(field, point): the metres from a point, [lon, lat],
// to the row's, for Select -- Distance("loc", []float64{13.4, 52.5}).As("m"),
// what Redis's GEOSEARCH ... WITHDIST answers with.
func Distance(field string, point any) Computed {
	f, err := fieldPath(field)
	return Computed{kind: "expr", sql: "distance(" + f + ", ?)", params: []any{point}, err: err}
}

// First is first(field), or first(field by key): the value of the row
// least by key -- by the order the rows were written without one -- that
// has a value; a bar's open is First("px", "at").
func First(field string, by ...string) Computed {
	return pick("first", field, by)
}

// Last is last(field [by key]): as First, the row greatest by key.
func Last(field string, by ...string) Computed {
	return pick("last", field, by)
}

// pick is First's and Last's text; Go has no optional argument, so by is
// variadic, and more than one key is refused rather than dropped.
func pick(fn, field string, by []string) Computed {
	f, err := fieldPath(field)
	if err != nil {
		return Computed{err: err}
	}
	switch len(by) {
	case 0:
		return Computed{kind: "expr", sql: fn + "(" + f + ")"}
	case 1:
		k, err := fieldPath(by[0])
		return Computed{kind: "expr", sql: fn + "(" + f + " by " + k + ")", err: err}
	}
	return Computed{err: refuse("%s() orders by one key", fn)}
}

func finiteNumber(v any) bool {
	switch n := v.(type) {
	case int, int8, int16, int32, int64, uint, uint8, uint16, uint32, uint64:
		return true
	case float32:
		return !math.IsNaN(float64(n)) && !math.IsInf(float64(n), 0)
	case float64:
		return !math.IsNaN(n) && !math.IsInf(n, 0)
	case json.Number:
		f, err := n.Float64()
		return err == nil && !math.IsInf(f, 0)
	}
	return false
}

// jsJSON writes a value as JSON.stringify does, for a message to quote.
func jsJSON(v any) string {
	var b strings.Builder
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		if _, ok := v.(json.Marshaler); ok { // a condition, named as a field
			return fmt.Sprintf("%T", v)
		}
		return fmt.Sprint(v)
	}
	return strings.TrimSuffix(b.String(), "\n")
}

// render is a document's value: Inc's and Expr's text.
func (c Computed) render(name string, bind *binder, write string) (string, error) {
	if c.err != nil {
		return "", c.err
	}
	if c.kind == "inc" {
		if write == "insert" {
			return "", refuse("inc() reads the row it changes: use it in update (field: %s)", name)
		}
		return "coalesce(" + name + ", 0) + " + bind.bind(c.by), nil
	}
	pieces := strings.Split(c.sql, "?")
	var out strings.Builder
	for i, p := range pieces[:len(pieces)-1] {
		if i >= len(c.params) {
			return "", refuse("expr(): more `?` placeholders than parameters")
		}
		out.WriteString(p)
		out.WriteString(bind.bind(c.params[i]))
	}
	if len(pieces)-1 != len(c.params) {
		return "", refuse("expr(): too many parameters given")
	}
	out.WriteString(pieces[len(pieces)-1])
	return ended(out.String()), nil
}

func renderDoc(doc any, bind *binder, write string) (string, error) {
	d, err := docOf(doc)
	if err != nil {
		return "", err
	}
	if len(d) == 0 {
		return "", refuse("cannot write an empty document")
	}
	parts := make([]string, len(d))
	for i, f := range d {
		p, err := fieldPath(f.Name)
		if err != nil {
			return "", err
		}
		v := ""
		switch c := f.Value.(type) {
		case Computed:
			v, err = c.render(p, bind, write)
		case *Computed:
			v, err = c.render(p, bind, write)
		default:
			v = bind.bind(f.Value)
		}
		if err != nil {
			return "", err
		}
		parts[i] = p + ": " + v
	}
	return "{" + strings.Join(parts, ", ") + "}", nil
}

// IfAbsent, among an insert's documents, is put ... if absent: a document
// whose id or @unique value a row holds is passed over and not counted,
// so a lock taken answers 1 and one held 0.
func IfAbsent() Opt { return opt(optIfAbsent, func(o *opts) { o.ifAbsent = true }) }

// Require, on any write (among an insert's documents, or Update's and
// Delete's options), is ... require n: unless the write wrote exactly n
// rows it is refused (412, CodeUnmet) and its batch put back.
func Require(n int) Opt { return opt(optRequire, func(o *opts) { o.require = intp(n) }) }

// Reason, beside Require on a write or among a read's Require options, is
// require n else '<reason>': the refusal says it, the *Error's Reason --
// the statement's own words, by which a caller tells "insufficient funds"
// from "no such account" where a Batch's At moves with every statement
// added in front. Written into the text, never a parameter, as the count
// is not; 1 to 200 bytes of UTF-8.
func Reason(text string) Opt { return opt(optReason, func(o *opts) { o.reason = strp(text) }) }

// Returning, among Update's and Delete's options -- and an insert's
// documents, and Upsert's -- is ... returning: the rows written answered
// rather than counted, in Result.Rows -- an insert's and an update's as
// written, ids and all, a delete's as they were -- under the fields
// named, "*" for every one. With Order and Limit it is a job queue's
// claim:
//
//	db.From("jobs").WhereCond(Raw("run_at <= now()")).Order("run_at", "asc").
//		Limit(10).Update(ctx, D("owner", me, "run_at", Expr("now() + ?", 30000),
//		"attempts", Inc(1)), Returning("*"))
func Returning(fields ...string) Opt {
	return opt(optReturning, func(o *opts) { o.returning, o.returningSet = fields, true })
}

// requireClause is " require n" for Require: a whole number from 0 written
// into the text -- FennecQL takes no parameter there: the count is what the
// statement guards, a constant of the code, where a page's limit and
// offset change with each request and go as parameters.
func requireClause(o opts) (string, error) {
	if o.require == nil {
		if o.reason != nil {
			return "", refuse("a reason says why a require refused, and goes with one")
		}
		return "", nil
	}
	if *o.require < 0 {
		return "", refuse("require takes a count of rows, a whole number from 0 (got %d)", *o.require)
	}
	reason, err := reasonClause(o.reason)
	if err != nil {
		return "", err
	}
	return " require " + strconv.Itoa(*o.require) + reason, nil
}

// reasonClause is " else '<reason>'" for Reason: written into the text, a
// quote doubled and a backslash escaped, as FennecQL takes it -- never a
// parameter, as the count is not: it is the statement's own words, by which
// a caller tells one refusal from another. 1 to 200 bytes of UTF-8, as the
// parser holds it: len counts bytes, so "ş" counts 2. A string that is not
// UTF-8 is refused: encoding/json would send each bad byte as U+FFFD, three
// bytes, so its length is not the text's. No backtick: the refusal quotes
// its statement with them, and the reason is read back as its words up to
// the first "(`".
func reasonClause(reason *string) (string, error) {
	if reason == nil {
		return "", nil
	}
	if *reason == "" || len(*reason) > 200 || !utf8.ValidString(*reason) {
		return "", refuse("a require's reason is a text of 1 to 200 bytes")
	}
	if strings.Contains(*reason, "`") {
		return "", refuse("a require's reason holds no backtick")
	}
	escaped := strings.ReplaceAll(strings.ReplaceAll(*reason, `\`, `\\`), "'", "''")
	return " else '" + escaped + "'", nil
}

// ToInsert is the put of the documents, not sent. An Opt among them --
// IfAbsent, Returning, Require, Reason -- is an option, not a document.
func (b *Builder) ToInsert(docs ...any) (string, []any, error) {
	if err := b.assertPlain("insert"); err != nil {
		return "", nil, err
	}
	list, options := docsAndOpts(docs)
	o, err := gather("insert", optIfAbsent|optRequire|optReason|optReturning, options)
	if err != nil {
		return "", nil, err
	}
	return b.put("put", list, o)
}

// ToInsertNew is the insert of the documents, not sent: a document naming
// an id a row holds is refused -- 409, CodeConflict -- and the statement,
// a block of one, put back whole, where ToInsert's put writes over that
// row. Returning, Require and Reason among them as ToInsert's; IfAbsent is
// refused, as passing over a held id is put's.
func (b *Builder) ToInsertNew(docs ...any) (string, []any, error) {
	if b.err != nil {
		return "", nil, b.err
	}
	list, options := docsAndOpts(docs)
	o, err := gather("insertNew", optRequire|optReason|optReturning, options)
	if o.ifAbsent {
		return "", nil, refuse("insertNew refuses a held id; to pass over one, insert(docs, { ifAbsent: true })")
	}
	if err != nil {
		return "", nil, err
	}
	if err := b.assertPlain("insert"); err != nil {
		return "", nil, err
	}
	return b.put("insert", list, o)
}

// docsAndOpts tells an insert's documents from the options among them.
func docsAndOpts(docs []any) ([]any, []Opt) {
	var options []Opt
	list := make([]any, 0, len(docs))
	for _, d := range docs {
		if o, ok := d.(Opt); ok {
			options = append(options, o)
		} else {
			list = append(list, d)
		}
	}
	return list, options
}

// put is ToInsert's and ToInsertNew's text, verb put or insert: one body,
// one returning and require.
func (b *Builder) put(verb string, list []any, o opts) (string, []any, error) {
	if len(list) == 0 {
		return "", nil, refuse("cannot write an empty document list")
	}
	bind := newBinder()
	parts := make([]string, len(list))
	for i, d := range list {
		s, err := renderDoc(d, bind, "insert")
		if err != nil {
			return "", nil, err
		}
		parts[i] = s
	}
	body := strings.Join(parts, ", ")
	if len(list) > 1 {
		body = "[" + body + "]"
	}
	if o.ifAbsent {
		body += " if absent"
	}
	returning, err := returningClause(o)
	if err != nil {
		return "", nil, err
	}
	required, err := requireClause(o)
	if err != nil {
		return "", nil, err
	}
	return bind.out(verb+" "+b.collection+" "+body+returning+required, nil)
}

// ToUpdate is the set of the rows the filter names, not sent; with no
// filter it is refused unless All is given or a Limit bounds it. Order and
// Limit before it pick the rows it writes -- the page a get with them
// answers -- and Returning answers them as written.
func (b *Builder) ToUpdate(patch any, options ...Opt) (string, []any, error) {
	if err := b.assertPlain("update"); err != nil {
		return "", nil, err
	}
	o, err := gather("update", optAll|optRequire|optReason|optReturning, options)
	if err != nil {
		return "", nil, err
	}
	bind := newBinder()
	body, err := renderDoc(patch, bind, "update")
	if err != nil {
		return "", nil, err
	}
	where, err := b.requireFilter("update", o, bind)
	if err != nil {
		return "", nil, err
	}
	pick, err := b.pick(o, bind)
	if err != nil {
		return "", nil, err
	}
	required, err := requireClause(o)
	if err != nil {
		return "", nil, err
	}
	return bind.out("set "+b.collection+" "+body+where+pick+required, nil)
}

// ToUpsert is put ... if absent else set {patch}, not sent: a document
// whose id or first @unique value a row holds sets that row by patch --
// an update's, Inc and Expr with it, and in an Expr new.f is the
// document's own f -- and every other one is inserted. The documents are
// a slice, since the patch comes after them as it does in every other
// SDK; their parameters are numbered first, then the patch's.
func (b *Builder) ToUpsert(docs []any, patch any, options ...Opt) (string, []any, error) {
	if err := b.assertPlain("upsert"); err != nil {
		return "", nil, err
	}
	if len(docs) == 0 {
		return "", nil, refuse("cannot write an empty document list")
	}
	o, err := gather("upsert", optRequire|optReason|optReturning, options)
	if err != nil {
		return "", nil, err
	}
	bind := newBinder()
	parts := make([]string, len(docs))
	for i, d := range docs {
		s, err := renderDoc(d, bind, "insert")
		if err != nil {
			return "", nil, err
		}
		parts[i] = s
	}
	body := strings.Join(parts, ", ")
	if len(docs) > 1 {
		body = "[" + body + "]"
	}
	set, err := renderDoc(patch, bind, "update")
	if err != nil {
		return "", nil, err
	}
	returning, err := returningClause(o)
	if err != nil {
		return "", nil, err
	}
	required, err := requireClause(o)
	if err != nil {
		return "", nil, err
	}
	return bind.out("put "+b.collection+" "+body+" if absent else set "+set+returning+required, nil)
}

// ToDelete is the del of the rows the filter names, not sent; with no
// filter it is refused unless All is given or a Limit bounds it. Order,
// Limit and Returning as ToUpdate's, the rows answered as they were: a
// pop.
func (b *Builder) ToDelete(options ...Opt) (string, []any, error) {
	if err := b.assertPlain("delete"); err != nil {
		return "", nil, err
	}
	o, err := gather("delete", optAll|optRequire|optReason|optReturning, options)
	if err != nil {
		return "", nil, err
	}
	bind := newBinder()
	where, err := b.requireFilter("delete", o, bind)
	if err != nil {
		return "", nil, err
	}
	pick, err := b.pick(o, bind)
	if err != nil {
		return "", nil, err
	}
	required, err := requireClause(o)
	if err != nil {
		return "", nil, err
	}
	return bind.out("del "+b.collection+where+pick+required, nil)
}

// ------------------------------------------------------------- endpoints

func (b *Builder) send(ctx context.Context, text string, params []any) ([]byte, head, error) {
	if b.client == nil {
		return nil, head{}, refuse("query is not bound to a connection: use db.From(...) (ToFennecQL() if you only want the text)")
	}
	return b.client.query(ctx, text, params)
}

// sendRead is send for a read: a client made WithReadsNearest marks it for
// a read replica near it, and a dropped connection sends it again
// (built), the builder's mark -- never Read's, a claim nothing checks.
func (b *Builder) sendRead(ctx context.Context, text string, params []any) ([]byte, head, error) {
	if b.client == nil {
		return b.send(ctx, text, params)
	}
	d := b.client.Read()
	d.built = true
	return d.query(ctx, text, params)
}

func (b *Builder) answer(ctx context.Context) ([]byte, error) {
	text, params, err := b.ToFennecQL()
	if err != nil {
		return nil, err
	}
	raw, _, err := b.sendRead(ctx, text, params)
	return raw, err
}

// Rows runs the query and hands back its rows.
func (b *Builder) Rows(ctx context.Context) ([]Row, error) {
	raw, err := b.answer(ctx)
	if err != nil {
		return nil, err
	}
	return rowsOf(raw)
}

// Answer runs the query and hands back its rows and what Facet counted
// over every row it matched.
func (b *Builder) Answer(ctx context.Context) (Answer, error) {
	raw, err := b.answer(ctx)
	if err != nil {
		return Answer{}, err
	}
	return answerOf(raw)
}

// RowsAs runs the query and decodes its rows into T by their json tags, as
// QueryAs does.
func RowsAs[T any](ctx context.Context, b *Builder) ([]T, error) {
	raw, err := b.answer(ctx)
	if err != nil {
		return nil, err
	}
	return rowsAs[T](raw)
}

// First runs the query with Limit(1) and hands back its row, or nil. An
// ungrouped aggregate answers one row as it is, and a limit over it picks
// the rows folded -- Select("count(*)").First counted one -- so it is asked
// without. An aggregate this release does not know, written through Expr, is
// read with Rows.
func (b *Builder) First(ctx context.Context) (Row, error) {
	one := b
	if !b.aggregate || len(b.group) > 0 {
		one = b.Limit(1)
	}
	rows, err := one.Rows(ctx)
	if err != nil || len(rows) == 0 {
		return nil, err
	}
	return rows[0], nil
}

// Count is how many rows match: `get ... count`, no row decoded.
func (b *Builder) Count(ctx context.Context) (int64, error) {
	c := b.step(func(d *Builder) error { d.count = true; return nil })
	rows, err := c.Rows(ctx)
	if err != nil || len(rows) == 0 {
		return 0, err
	}
	n, _ := rows[0]["count"].(float64)
	return int64(n), nil
}

// Explain is the path the query took, a line a step; the query runs to
// tell.
func (b *Builder) Explain(ctx context.Context) ([]string, error) {
	text, params, err := b.ToFennecQL()
	if err != nil {
		return nil, err
	}
	raw, _, err := b.sendRead(ctx, "explain "+text, params)
	if err != nil {
		return nil, err
	}
	rows, err := rowsOf(raw)
	lines := make([]string, 0, len(rows))
	for _, r := range rows {
		s, _ := r["plan"].(string)
		lines = append(lines, s)
	}
	return lines, err
}

func (b *Builder) exec(ctx context.Context, text string, params []any) (Result, error) {
	raw, h, err := b.send(ctx, text, params)
	if err != nil {
		return Result{}, err
	}
	r, err := resultOf(raw)
	if err != nil {
		return Result{}, fmt.Errorf("fennecdb: a write answered %q", raw)
	}
	r.Seq, r.Replayed = h.seq, h.replayed
	return r, nil
}

// Insert puts the documents -- Docs, maps or structs -- and hands back how
// many were written (Result.Affected); with IfAbsent among them, those
// whose id or @unique value was held are left out, and with Returning
// the rows written, ids and all, in Result.Rows. None is no request.
func (b *Builder) Insert(ctx context.Context, docs ...any) (Result, error) {
	n := 0
	for _, d := range docs {
		if _, ok := d.(Opt); !ok {
			n++
		}
	}
	if n == 0 {
		return Result{}, b.err
	}
	text, params, err := b.ToInsert(docs...)
	if err != nil {
		return Result{}, err
	}
	return b.exec(ctx, text, params)
}

// InsertNew inserts the documents, refusing the statement whole -- an
// *Error of Status 409, CodeConflict -- where one names an id a row
// holds, which Insert's put writes over; it hands back how many were
// written, or with Returning the rows. None is no request.
func (b *Builder) InsertNew(ctx context.Context, docs ...any) (Result, error) {
	if list, _ := docsAndOpts(docs); len(list) == 0 {
		return Result{}, b.err
	}
	text, params, err := b.ToInsertNew(docs...)
	if err != nil {
		return Result{}, err
	}
	return b.exec(ctx, text, params)
}

// Upsert inserts each document, or, where a row holds its id or @unique
// value, sets that row by patch -- Upsert(ctx, []any{D("key", k, "n", 1)},
// D("n", Expr("n + new.n"))) -- and hands back the rows set and made
// together, with Returning those rows in Result.Rows. No document is no
// request.
func (b *Builder) Upsert(ctx context.Context, docs []any, patch any, options ...Opt) (Result, error) {
	if len(docs) == 0 {
		return Result{}, b.err
	}
	text, params, err := b.ToUpsert(docs, patch, options...)
	if err != nil {
		return Result{}, err
	}
	return b.exec(ctx, text, params)
}

// Update sets patch's fields on the rows the filter names; with no filter
// it is refused unless All is given.
func (b *Builder) Update(ctx context.Context, patch any, options ...Opt) (Result, error) {
	text, params, err := b.ToUpdate(patch, options...)
	if err != nil {
		return Result{}, err
	}
	return b.exec(ctx, text, params)
}

// Delete deletes the rows the filter names; with no filter it is refused
// unless All is given.
func (b *Builder) Delete(ctx context.Context, options ...Opt) (Result, error) {
	text, params, err := b.ToDelete(options...)
	if err != nil {
		return Result{}, err
	}
	return b.exec(ctx, text, params)
}

// ------------------------------------------------------------------ calls

// Params is an object of values by name: a call's arguments, or its claims.
//
//	db.Call(ctx, "transfer", fennecdb.Params{"from": 1, "to": 2, "amount": 300})
type Params = map[string]any

// Call is a call of a named statement, not sent: `call <name> $1` with the
// arguments the one parameter, and `as $2` after them when claims are given.
// NewCall makes one and ToCall its text and parameters; Client.Call makes
// one and sends it. A *Call never changes once made, and the values it holds
// are parameters, never the text -- the name is the one thing written into
// it, which is why it is checked.
type Call struct {
	err    error
	name   string
	args   map[string]any // nil: none; an empty map is one empty argument
	claims map[string]any
}

// CallOpt is an option of a call.
type CallOpt func(*callOpts)

type callOpts struct {
	claims any
}

// Claims are the claims the call is made with (`as $n`): an object of
// values by name -- Params, a struct with json tags, a Doc -- or nil for
// none. Only the server's own token says them: a scoped token's claims are
// its own.
func Claims(claims any) CallOpt {
	return func(o *callOpts) { o.claims = claims }
}

// statementName is the engine's rule for a named statement's name: ASCII
// letters, digits and `_`, a letter first, at most 59 bytes -- a path
// segment with nothing to escape.
func statementName(name string) bool {
	if name == "" || len(name) > 59 {
		return false
	}
	for i := 0; i < len(name); i++ {
		c := name[i]
		letter := c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z'
		if !(letter || i > 0 && (c == '_' || c >= '0' && c <= '9')) {
			return false
		}
	}
	return true
}

// NewCall is a call of the statement name with args, an object of values
// by name -- Params, a struct with json tags, a Doc. nil is no arguments
// (`call stamp`); an empty map is one empty argument (`call stamp $1`). The
// values are parameters as an insert's are: a time.Time its ISO text, a
// []float32 its numbers. A name or an object that is not one is refused as
// the query builder's steps are: ToCall and Err tell, and nothing is sent.
func NewCall(name string, args any, options ...CallOpt) *Call {
	c := &Call{}
	if !statementName(name) {
		c.err = refuse("invalid statement name: %s", jsQuote(name))
		return c
	}
	c.name = name
	var o callOpts
	for _, opt := range options {
		opt(&o)
	}
	if c.args, c.err = callObject(args, "arguments"); c.err != nil {
		return c
	}
	c.claims, c.err = callObject(o.claims, "claims")
	return c
}

// callObject is an object of values by name as the parameter it goes as:
// nil where there is none (nil, a nil map or pointer), a refusal for
// anything that does not marshal to an object. A Doc, a map and a struct
// are read as a document is.
func callObject(v any, what string) (map[string]any, error) {
	refused := refuse("a call's %s are an object of values by name", what)
	if v == nil {
		return nil, nil
	}
	var obj any
	switch d := v.(type) {
	case Doc:
		doc, err := docOf(d)
		if err != nil {
			return nil, err
		}
		obj = doc
	case map[string]any:
		if d == nil {
			return nil, nil
		}
		obj = d
	default:
		rv := reflect.ValueOf(v)
		for rv.Kind() == reflect.Pointer || rv.Kind() == reflect.Interface {
			if rv.IsNil() {
				return nil, nil
			}
			rv = rv.Elem()
		}
		switch rv.Kind() {
		case reflect.Map:
			if rv.Type().Key().Kind() != reflect.String {
				return nil, refused
			}
			if rv.IsNil() {
				return nil, nil
			}
			m := make(map[string]any, rv.Len())
			for it := rv.MapRange(); it.Next(); {
				m[it.Key().String()] = it.Value().Interface()
			}
			obj = m
		case reflect.Struct:
			// As encoding/json writes it, which a type's own MarshalJSON
			// may make anything of.
			raw, err := json.Marshal(rv.Interface())
			if err != nil {
				return nil, err
			}
			if raw = bytes.TrimSpace(raw); len(raw) == 0 || raw[0] != '{' {
				return nil, refused
			}
			doc, err := docOfStruct(raw, rv.Interface())
			if err != nil {
				return nil, err
			}
			obj = doc
		default:
			return nil, refused
		}
	}
	if err := notText(obj); err != nil {
		return nil, err
	}
	out, _ := normalize(obj).(map[string]any)
	if out == nil {
		return nil, refused
	}
	return out, nil
}

// Name is the statement's name; "" for a call that was refused.
func (c *Call) Name() string { return c.name }

// Err is the first thing NewCall refused, or nil.
func (c *Call) Err() error { return c.err }

// ToCall is the call's FennecQL and its parameters, not sent: `call stamp`,
// `call transfer $1`, `call mine $1 as $2`, and `call stamp as $1` with
// claims alone. The parameters are fresh each time, so a caller changing
// them changes nothing of the call.
func (c *Call) ToCall() (string, []any, error) {
	if c.err != nil {
		return "", nil, c.err
	}
	params := []any{}
	text := "call " + c.name
	if c.args != nil {
		params = append(params, normalize(c.args))
		text += fmt.Sprintf(" $%d", len(params))
	}
	if c.claims != nil {
		params = append(params, normalize(c.claims))
		text += fmt.Sprintf(" as $%d", len(params))
	}
	return text, params, nil
}
