package fennecdb

import (
	"reflect"
	"testing"
)

// What a later release adds keeps what was built on 1.0 building
// (docs/design/integrations.md, "How an SDK's types grow"): `a == b` and a
// map keyed by one of these stop compiling over a field that is a slice, a
// map or a function. Each gains a field of another kind, or a pointer to one.
func TestAStructThatComparesGoesOnComparing(t *testing.T) {
	for _, v := range []any{
		Client{}, Cond{}, DocField{}, Error{}, FacetCount{}, HeldSlot{},
		LastRun{}, Parameter{}, QueryError{}, Retry{}, SchemaRefusal{},
	} {
		typ := reflect.TypeOf(v)
		for i := 0; i < typ.NumField(); i++ {
			if f := typ.Field(i); !f.Type.Comparable() {
				t.Errorf("%s.%s is a %s: %s compares no more", typ.Name(), f.Name, f.Type, typ.Name())
			}
		}
	}
}
