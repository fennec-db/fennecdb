//! What `GET /collections` says of a schema, word for word.
//!
//! These words are an app's: a replica, in a phone's file or a page, makes its
//! collection of them, keeps the text it made, and compares the text a later
//! listing makes with it (`fennec_abi::sync::shape::read`, `schemaDDL` in
//! `web/fennec.js`). A setting put in another order, a default left out until
//! now written out, a type under another name: each is another text to every
//! app there is, which makes its collection again and is sent the whole of it
//! once more -- and a word the app's own release does not read costs it the
//! index, or the field its type. An app in a store cannot be mended after. So
//! from 1.0 on what is listed here is listed in these words, and only what a
//! server of this release never lists, a new type or index, a setting or a
//! member an app is told of for the first time, may join them
//! (docs/design/native-and-sync.md, *What 1.x owes a replica of an earlier
//! 1.x*). A failure here is a change to take back, not a line to write again.
//!
//! No `default` is among them: this release keeps none, a `create table`'s
//! refused, and a server that will lists it beside a `required` field it
//! fills. An object's listing is held to the server's by
//! `integrations/cloudflare/parity.test.js`.

use fennec_core::engine::Database;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};

/// Each collection as it is declared, and as it is listed.
const LISTED: [(&str, &str); 6] = [
    (
        "create collection types (b bool, i int, f float, t text, y bytes, at timestamp, \
         v vector<3>, h vector<3, f16>, s sparse<30522>, ints [int], names [text], j json, \
         loc geo)",
        concat!(
            r#"{"name":"types","fields":["#,
            r#"{"name":"b","type":"bool","index":null,"required":false},"#,
            r#"{"name":"i","type":"int","index":null,"required":false},"#,
            r#"{"name":"f","type":"float","index":null,"required":false},"#,
            r#"{"name":"t","type":"text","index":null,"required":false},"#,
            r#"{"name":"y","type":"bytes","index":null,"required":false},"#,
            r#"{"name":"at","type":"timestamp","index":null,"required":false},"#,
            r#"{"name":"v","type":"vector<3>","index":null,"required":false},"#,
            r#"{"name":"h","type":"vector<3, f16>","index":null,"required":false},"#,
            r#"{"name":"s","type":"sparse<30522>","index":null,"required":false},"#,
            r#"{"name":"ints","type":"[int]","index":null,"required":false},"#,
            r#"{"name":"names","type":"[text]","index":null,"required":false},"#,
            r#"{"name":"j","type":"json","index":null,"required":false},"#,
            r#"{"name":"loc","type":"geo","index":null,"required":false}]}"#
        ),
    ),
    (
        "create collection indexes (h int @hash, u text @unique, s int @sorted, \
         js json @sorted, at timestamp @ttl(90m), sp sparse<100> @inverted, loc geo @geo)",
        concat!(
            r#"{"name":"indexes","fields":["#,
            r#"{"name":"h","type":"int","index":"hash","required":false},"#,
            r#"{"name":"u","type":"text","index":"unique","required":false},"#,
            r#"{"name":"s","type":"int","index":"sorted","required":false},"#,
            r#"{"name":"js","type":"json","index":"sorted","required":false},"#,
            r#"{"name":"at","type":"timestamp","index":"ttl(90m)","required":false},"#,
            r#"{"name":"sp","type":"sparse<100>","index":"inverted","required":false},"#,
            r#"{"name":"loc","type":"geo","index":"geo","required":false}]}"#
        ),
    ),
    (
        "create collection expiries (at timestamp @ttl(1500ms))",
        r#"{"name":"expiries","fields":[{"name":"at","type":"timestamp","index":"ttl(1500ms)","required":false}]}"#,
    ),
    // `ef_construction` is not said, nor `quant=none`.
    (
        "create collection vectors (a vector<3> @hnsw, b vector<3> @hnsw(l2), \
         c vector<3> @hnsw(dot), d vector<3> @hnsw(cosine, m=24), \
         e vector<3> @hnsw(cosine, ef_construction=400), f vector<3> @hnsw(cosine, ef_search=64), \
         g vector<3> @hnsw(l2, quant=int8), h vector<3, f16> @hnsw(cosine, quant=bit), \
         i vector<3> @hnsw(dot, quant=none, ef_search=50, m=8))",
        concat!(
            r#"{"name":"vectors","fields":["#,
            r#"{"name":"a","type":"vector<3>","index":"hnsw(cosine, m=16, ef_search=100)","required":false},"#,
            r#"{"name":"b","type":"vector<3>","index":"hnsw(l2, m=16, ef_search=100)","required":false},"#,
            r#"{"name":"c","type":"vector<3>","index":"hnsw(dot, m=16, ef_search=100)","required":false},"#,
            r#"{"name":"d","type":"vector<3>","index":"hnsw(cosine, m=24, ef_search=100)","required":false},"#,
            r#"{"name":"e","type":"vector<3>","index":"hnsw(cosine, m=16, ef_search=100)","required":false},"#,
            r#"{"name":"f","type":"vector<3>","index":"hnsw(cosine, m=16, ef_search=64)","required":false},"#,
            r#"{"name":"g","type":"vector<3>","index":"hnsw(l2, m=16, ef_search=100, quant=int8)","required":false},"#,
            r#"{"name":"h","type":"vector<3, f16>","index":"hnsw(cosine, m=16, ef_search=200, quant=bit)","required":false},"#,
            r#"{"name":"i","type":"vector<3>","index":"hnsw(dot, m=8, ef_search=50)","required":false}]}"#
        ),
    ),
    (
        "create collection words (a text @text, b text @text(k1=1.2), c text @text(b=0.75), \
         d text @text(prefix=6), e text @text(prefix=6, prefix_min=2), f text @text(chars), \
         g text @text(accents), \
         h text @text(accents, chars, prefix_min=4, prefix=8, b=1, k1=1.25), \
         i text @hash @text, j text @unique @text(prefix=5), k text @sorted @text(accents))",
        concat!(
            r#"{"name":"words","fields":["#,
            r#"{"name":"a","type":"text","index":"text(k1=0.9, b=0.4)","required":false},"#,
            r#"{"name":"b","type":"text","index":"text(k1=1.2, b=0.4)","required":false},"#,
            r#"{"name":"c","type":"text","index":"text(k1=0.9, b=0.75)","required":false},"#,
            r#"{"name":"d","type":"text","index":"text(k1=0.9, b=0.4, prefix=6)","required":false},"#,
            r#"{"name":"e","type":"text","index":"text(k1=0.9, b=0.4, prefix=6, prefix_min=2)","required":false},"#,
            r#"{"name":"f","type":"text","index":"text(k1=0.9, b=0.4, chars)","required":false},"#,
            r#"{"name":"g","type":"text","index":"text(k1=0.9, b=0.4, accents)","required":false},"#,
            r#"{"name":"h","type":"text","index":"text(k1=1.25, b=1, prefix=8, prefix_min=4, chars, accents)","required":false},"#,
            r#"{"name":"i","type":"text","index":"hash","also":"text(k1=0.9, b=0.4)","required":false},"#,
            r#"{"name":"j","type":"text","index":"unique","also":"text(k1=0.9, b=0.4, prefix=5)","required":false},"#,
            r#"{"name":"k","type":"text","index":"sorted","also":"text(k1=0.9, b=0.4, accents)","required":false}]}"#
        ),
    ),
    (
        "create collection orders (key text @unique required, name text collate tr @sorted, \
         city text nocase collate und, email text @unique nocase required, \
         tags [text] collate root, meta json, at timestamp, n int, @sorted(name, at desc), \
         @unique(email, n), @sorted(meta.lang, n, at))",
        concat!(
            r#"{"name":"orders","fields":["#,
            r#"{"name":"key","type":"text","index":"unique","required":true},"#,
            r#"{"name":"name","type":"text","index":"sorted","required":false,"collate":"tr"},"#,
            r#"{"name":"city","type":"text","index":null,"required":false,"collate":"und","nocase":true},"#,
            r#"{"name":"email","type":"text","index":"unique","required":true,"nocase":true},"#,
            r#"{"name":"tags","type":"[text]","index":null,"required":false,"collate":"und"},"#,
            r#"{"name":"meta","type":"json","index":null,"required":false},"#,
            r#"{"name":"at","type":"timestamp","index":null,"required":false},"#,
            r#"{"name":"n","type":"int","index":null,"required":false}],"#,
            r#""indexes":["sorted(name, at desc)","unique(email, n)","sorted(meta.lang, n, at)"]}"#
        ),
    ),
];

#[test]
fn the_listing_says_a_schema_in_the_words_every_replica_keeps() {
    let mut db = Database::new();
    for (declared, _) in LISTED {
        db.execute(&fennec_ql::parse_one(declared).unwrap())
            .unwrap();
    }
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        ..Config::default()
    };
    let server = Server::new(Arc::new(RwLock::new(db)), cfg);
    let listener = server.bind().expect("bind");
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || server.serve_on(listener));
    let mut conn = TcpStream::connect(at).unwrap();
    conn.write_all(b"GET /collections HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut answer = String::new();
    conn.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    // A collection at a time, so a failure shows the one that moved.
    let mut rest = body;
    for (i, (_, listed)) in LISTED.iter().enumerate() {
        rest = rest
            .strip_prefix(if i == 0 { '[' } else { ',' })
            .expect(rest);
        let (one, more) = rest.split_at(listed.len().min(rest.len()));
        assert_eq!(one, *listed);
        rest = more;
    }
    assert_eq!(rest, "]");
}
