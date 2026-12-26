package fennecdb

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
)

// SchemaPlan is what the engine found comparing the server's schema with
// the one the code declares, and did: the FennecQL that adds what is
// missing, the migrations it recorded, and what it refused, each with how
// to resolve it.
type SchemaPlan struct {
	Applied    bool            `json:"applied"`
	Ran        bool            `json:"ran"`
	Migrations []int           `json:"migrations"`
	Statements []string        `json:"statements"`
	Refusals   []SchemaRefusal `json:"refusals"`
}

// SchemaRefusal is a difference no open applies: one that would lose data
// or could mean two things. Kind names which, a string later releases may add
// to; Message and Fix say it in words.
type SchemaRefusal struct {
	Kind       string  `json:"kind"`
	Collection string  `json:"collection"`
	Field      *string `json:"field"`
	Message    string  `json:"message"`
	Fix        string  `json:"fix"`
}

// SchemaError is a schema the server's differs from in what no open
// applies; errors.As finds it, and Refusals says each difference.
type SchemaError struct {
	Refusals []SchemaRefusal
}

func (e *SchemaError) Error() string {
	var b strings.Builder
	b.WriteString("fennecdb: the database's schema differs from the code's:")
	for _, r := range e.Refusals {
		b.WriteString("\n  - " + r.Message + "\n    " + r.Fix)
	}
	return b.String()
}

// Rebuild is a migration making a field again as the code declares it --
// its index, its collation -- its values copied: what changes an index,
// which no statement changes in place.
func Rebuild(collection, field string) any {
	return map[string]any{"rebuild": map[string]string{"collection": collection, "field": field}}
}

// Schema checks the server's schema against fennecql -- `create collection`
// and `create index` statements, a schema.fennecql file -- in the engine.
// The server owns its schema: it is compared, and nothing applied, unless
// migrate -- with the server's token -- runs the migrations it has not
// recorded, in order, and adds what only adds, all one block. A migration
// is FennecQL text or Rebuild(...). A difference that would lose data or
// could mean two things is a *SchemaError; an apply the rows refuse -- two
// holding a value declared @unique -- an *Error, as a statement's is.
func (c *Client) Schema(ctx context.Context, fennecql string, migrations []any, migrate bool) (SchemaPlan, error) {
	if migrations == nil {
		migrations = []any{}
	}
	body, err := json.Marshal(map[string]any{"format": 1, "fennecql": fennecql, "migrations": migrations})
	if err != nil {
		return SchemaPlan{}, err
	}
	path := "/_schema/plan?mode=follow"
	if migrate {
		path = "/_schema/apply"
	}
	var plan SchemaPlan
	raw, _, err := c.do(ctx, "POST", path, "application/json", body, 0)
	var refused *Error
	if err != nil && !(errors.As(err, &refused) && refused.Status == 409) {
		return plan, err
	}
	// An apply's 409 is the plan it refused, naming each difference, or a
	// refusal as any other's, naming none: two rows holding a value the
	// code declares @unique. The differences tell them apart, never what
	// stands beside them.
	unread := json.Unmarshal(raw, &plan)
	switch {
	case unread == nil && len(plan.Refusals) > 0:
		return plan, &SchemaError{Refusals: plan.Refusals}
	case err != nil:
		return SchemaPlan{}, err
	}
	return plan, unread
}
