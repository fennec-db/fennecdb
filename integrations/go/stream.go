package fennecdb

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// Event is one event of a subscription.
type Event struct {
	// Type is "seed" -- Rows is the whole shape, which replaces what the
	// subscriber held -- "change" -- Puts and Dels since the last event --
	// or "error", the last event, with Err: an *Error of Status 401 where
	// the server ended the stream at its token's exp. A seed past a
	// mebibyte of rows comes in parts of one Seq: Part 0 replaces what the
	// subscriber held, each after it adds its Rows, and the last has More
	// false; a Part 0 coming again is the seed begun again. A string later
	// releases may add to: pass over a type you do not know.
	Type   string
	Seq    uint64 // the change the event brings the shape up to
	Rows   []Row
	Part   int  // which part of a seed: 0 for its first, or its only
	More   bool // more parts of the seed follow
	Puts   []Row
	Dels   []int64
	Schema bool // the collection's schema changed
	// History is the history Seq is of, which a seed's last part names
	// where it is not the root's ("" then): resume with
	// since=<seq>@<History>. A server back from a power loss at an older
	// change forks its history there, and a stream resumed past that
	// change -- with since=<seq> alone, read as the root's -- is seeded
	// again rather than answered from changes it was sent under other
	// numbers.
	History string
	Err     error
}

// Subscribe streams a collection's rows that match filter, and every change
// to them, over server-sent events (GET /<collection>/changes): a seed
// first, then each change as it lands. filter is the REST surface's query
// string -- year=gte.2024, where=<a FennecQL condition>, select=title,year,
// since=<a seq> to resume, since=<a seq>@<History> where the last seed named
// a History -- and takes no parameters. The channel closes
// when ctx is done or the stream ends; a stream that ends for any other
// reason sends an "error" event first -- one whose event passes 128 MiB, a
// figure the server's never reach, among them.
func (c *Client) Subscribe(ctx context.Context, collection string, filter url.Values) (<-chan Event, error) {
	path := c.base + "/" + url.PathEscape(collection) + "/changes"
	if q := filter.Encode(); q != "" {
		path += "?" + q
	}
	// Its head within the timeout, sent again as a GET is; its body for as
	// long as the caller reads.
	a, err := c.ask(ctx, call{method: http.MethodGet, url: path, accept: "text/event-stream", stream: true})
	if err != nil {
		return nil, err
	}
	res := a.res
	if res.StatusCode != http.StatusOK {
		// A stream near waits for the client's position as a read does,
		// and a 504 is a read near's: no copy holds it, home either --
		// the write lost in a failover of home, which says where it
		// stands, the client's position from here on -- and the stream
		// opens home with no mark. Taken as an error, every stream near
		// after it was refused for good.
		if c.toldBy(a.sent, res.StatusCode, a.raw) {
			home := *c
			home.read, home.after = false, 0
			return home.Subscribe(ctx, collection, filter)
		}
		return nil, errorOf(res.StatusCode, a.raw)
	}
	out := make(chan Event, 16)
	go func() {
		defer close(out)
		defer a.end()
		defer res.Body.Close()
		send := func(e Event) bool {
			select {
			case out <- e:
				return true
			case <-ctx.Done():
				return false
			}
		}
		r := bufio.NewReader(res.Body)
		var name string
		var data []byte
		for {
			line, err := lineOf(r, eventMost-len(name)-len(data))
			if err != nil {
				if ctx.Err() == nil {
					if errors.Is(err, io.EOF) {
						err = errors.New("fennecdb: the subscription ended")
					}
					send(Event{Type: "error", Err: err})
				}
				return
			}
			line = bytes.TrimRight(line, "\r\n")
			switch {
			case len(line) == 0:
				if name != "" || data != nil {
					e := eventOf(name, data)
					if !send(e) || e.Type == "error" {
						return
					}
				}
				name, data = "", nil
			case line[0] == ':': // a keep-alive
			case bytes.HasPrefix(line, []byte("event:")):
				name = strings.TrimSpace(string(line[6:]))
			case bytes.HasPrefix(line, []byte("data:")):
				data = append(data, bytes.TrimPrefix(line[5:], []byte(" "))...)
			}
		}
	}()
	return out, nil
}

// eventMost is the most a subscription holds of one event, 128 MiB: its
// name, its data so far and the line not yet ended. Past it the stream ends
// with an "error" event naming the figure, as a replica's does; the
// server's largest event is under it. Read whole, a line that never ended
// -- a broken or hostile server's, a proxy's -- grew until the process ran
// out of memory. A variable for the tests alone, which shorten it.
var eventMost = 128 << 20

var errEventPast = errors.New("fennecdb: an event past 128 MiB")

// lineOf reads a line of r, its end and all, of most bytes at most: past
// them errEventPast, the rest of it unread.
func lineOf(r *bufio.Reader, most int) ([]byte, error) {
	var line []byte
	for {
		piece, err := r.ReadSlice('\n')
		if len(piece) > most-len(line) {
			return nil, errEventPast
		}
		line = append(line, piece...)
		if err != bufio.ErrBufferFull {
			return line, err
		}
	}
}

func eventOf(name string, data []byte) Event {
	var body struct {
		Seq     uint64  `json:"seq"`
		Rows    []Row   `json:"rows"`
		Part    int     `json:"part"`
		More    bool    `json:"more"`
		Puts    []Row   `json:"puts"`
		Dels    []int64 `json:"dels"`
		Schema  bool    `json:"schema"`
		History string  `json:"history"`
		Error   string  `json:"error"`
		Status  int     `json:"status"`
	}
	if err := json.Unmarshal(data, &body); err != nil {
		return Event{Type: "error", Err: fmt.Errorf("fennecdb: an event of the subscription: %w", err)}
	}
	if name == "error" {
		// The server ends a stream at its token's exp with status 401: an
		// *Error, as the refused request it stands for, for the caller to
		// subscribe again with a fresh token.
		if body.Status != 0 {
			return Event{Type: "error", Err: errorOf(body.Status, data)}
		}
		return Event{Type: "error", Err: errors.New("fennecdb: " + body.Error)}
	}
	return Event{Type: name, Seq: body.Seq, Rows: body.Rows, Part: body.Part, More: body.More, Puts: body.Puts, Dels: body.Dels, Schema: body.Schema, History: body.History}
}

// Change is one write on the server's disk. Op is a string later releases may
// add to. An alter changes rows and names none: at it, and at an Op it does
// not know, a copy reads that collection again.
type Change struct {
	Seq        uint64 `json:"seq"`
	At         int64  `json:"at"` // when the primary wrote it, ms since the epoch
	Collection string `json:"collection"`
	Op         string `json:"op"` // put, del, create, alter or drop
	ID         int64  `json:"id"`
	Doc        Row    `json:"doc"` // a put's document, as written
}

// ChangeBatch is what Changes hands over, and Next the last write it holds:
// the since to read on from, so that nothing is missed or had twice. Seq is
// the last write the database holds (Fennec-Seq): a Next that has reached it
// has every write there is.
type ChangeBatch struct {
	Changes []Change
	Next    uint64
	Seq     uint64
}

// Changes reads the writes on the server's disk after since (GET
// /_changes; fennec-server --cdc, or a primary with --replication-token):
// 1 000 at most. With wait, an answer that would hold none waits that long
// for a write, 30 seconds at most. A since the server no longer keeps is a
// 410, whose Message says the first it does.
func (c *Client) Changes(ctx context.Context, since uint64, wait time.Duration) (ChangeBatch, error) {
	q := url.Values{"since": {strconv.FormatUint(since, 10)}}
	if wait > 0 {
		q.Set("wait", strconv.FormatInt(wait.Milliseconds(), 10))
	}
	raw, h, err := c.do(ctx, http.MethodGet, "/_changes?"+q.Encode(), "", nil, wait)
	if err != nil {
		return ChangeBatch{}, err
	}
	b := ChangeBatch{Next: since}
	if h.hasNext {
		b.Next = h.next
	}
	b.Seq = max(h.seq, b.Next)
	for _, line := range bytes.Split(raw, []byte("\n")) {
		if len(bytes.TrimSpace(line)) == 0 {
			continue
		}
		var ch Change
		if err := json.Unmarshal(line, &ch); err != nil {
			return ChangeBatch{}, fmt.Errorf("fennecdb: a line of /_changes: %w", err)
		}
		b.Changes = append(b.Changes, ch)
	}
	return b, nil
}
