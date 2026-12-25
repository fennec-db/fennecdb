import Testing

@testable import FennecDB

/// The query builder held to integrations/builder-golden.json: the text and
/// parameters the JavaScript builder makes of every chain there, refusals
/// by their message. The endpoints' statements are read off a recording
/// executor. Run against a database too (`theBuilderAnswersAsTheText`).
@Suite struct Golden {
    static let cases: [Value] = {
        let text = goldenText()
        return (try? Value.parse(text))?.array ?? []
    }()

    static var names: [String] { cases.compactMap { $0["name"]?.string } }

    @Test func theFileHoldsEnoughCases() {
        #expect(Golden.cases.count >= 150, "\(Golden.cases.count) cases")
    }

    @Test(arguments: Golden.names)
    func aCase(_ name: String) async throws {
        let c = Golden.cases.first { $0["name"]?.string == name }!
        // A case's params by name: each `$param` of a name is the one `.param`.
        let (text, params, error) = await Golden.$held.withValue(Held()) { await Golden.run(c["steps"]!.array!) }
        if let want = c["error"]?.string {
            #expect(error == want, "\(name): made \(text ?? "nothing")")
            return
        }
        #expect(error == nil, "\(name)")
        #expect(text == c["text"]?.string, "\(name)")
        #expect(Golden.same(.array(params ?? []), c["params"]!), "\(name): \(Value.array(params ?? []).json)")
    }

    // ------------------------------------------------------------ the steps

    /// The `$param`s of the case being run, by name.
    final class Held: @unchecked Sendable { var byName: [String: Value] = [:] }
    @TaskLocal static var held = Held()

    /// An argument as a Swift caller hands it over: `$date` a `Date`, `$f32`
    /// a `[Float]`, an object a `Value` of its fields in order, `$param` a
    /// `.param`, the same one wherever its name comes again.
    static func value(_ v: Value) -> Value {
        switch v {
        case .object(let r):
            if let p = r["$param"]?.array {
                let name = p[0].string!
                if let held = Golden.held.byName[name] { return held }
                let made = Value.param(value(p[1]))
                Golden.held.byName[name] = made
                return made
            }
            if let d = r["$date"]?.string { return date(d) }
            if let f = r["$f32"]?.array { return .floats(f.map { Float($0.double!) }) }
            if let n = r["$inc"] { return .inc(n) }
            if let e = r["$expr"]?.array { return .expr(e[0].string!, e.dropFirst().map(value)) }
            return .object(Row(zip(r.keys, r.values.map(value)).map { ($0, $1) }))
        case .array(let a): return .array(a.map(value))
        default: return v
        }
    }

    /// A select item or a group key: a name as itself, `$expr`, `$bucket`,
    /// `$countDistinct`, `$distance`, `$first`, `$last` as `Column`'s, `$as` naming one.
    static func column(_ v: Value) throws -> Column {
        if let name = v.string { return Column(name) }
        if let e = v["$expr"]?.array { return .expr(e[0].string!, e.dropFirst().map(value)) }
        if let b = v["$bucket"]?.array { return try .bucket(b[0].string!, b[1].string!, b.count > 2 ? b[2].string! : nil) }
        if let f = v["$countDistinct"]?.string { return try .countDistinct(f) }
        if let d = v["$distance"]?.array { return try .distance(d[0].string!, value(d[1])) }
        if let f = v["$first"]?.array { return try .first(f[0].string!, by: f.count > 1 ? f[1].string! : nil) }
        if let f = v["$last"]?.array { return try .last(f[0].string!, by: f.count > 1 ? f[1].string! : nil) }
        if let a = v["$as"]?.array { return try column(a[0]).as(a[1].string!) }
        Issue.record("no column \(v.json)")
        return Column("")
    }

    /// An inner query of `in`: the steps of a chain from `from`, unended.
    static func query(_ v: Value) throws -> Query {
        let steps = v["$query"]!.array!
        var q = try Query.from(steps[0]["args"]![0]!.string!)
        for s in steps.dropFirst() { q = try step(q, s["op"]!.string!, s["args"]?.array ?? []) }
        return q
    }

    static func cond(_ v: Value) throws -> Cond {
        if let or = v["$or"]?.array { return .or(try or.map(cond)) }
        if let and = v["$and"]?.array { return .and(try and.map(cond)) }
        if let not = v["$not"] { return .not(try cond(not)) }
        if let raw = v["$raw"]?.array {
            return Cond(.raw(raw[0].string!, raw.dropFirst().map { value($0) as any FennecValue }))
        }
        let r = v.object!
        // A field whose `in` is an inner query is a condition of its own,
        // joined to the others with `and`.
        if r.values.contains(where: { $0["in"]?["$query"] != nil }) {
            return Cond(.and(try zip(r.keys, r.values).map { k, spec in
                if let inner = spec["in"], inner["$query"] != nil { return .in(k, try query(inner)) }
                return .fields(Row([(k, value(spec))]))
            }))
        }
        return .fields(Row(zip(r.keys, r.values.map(value)).map { ($0, $1) }))
    }

    static func opt(_ args: [Value], _ at: Int, _ name: String) -> Value? {
        args.count > at ? args[at][name] : nil
    }

    static func sortKeys(_ v: Value?) -> [SortKey] {
        guard let v else { return [] }
        if let s = v.string { return [SortKey(s)] }
        return v.array!.map { k in
            if let s = k.string { return SortKey(s) }
            let a = k.array!
            return SortKey(a[0].string!, a.count > 1 ? a[1].string! : "asc", collate: a.count > 2 ? a[2]["collate"]?.string : nil)
        }
    }

    static func step(_ q: Query, _ op: String, _ a: [Value]) throws -> Query {
        switch (op, a.count) {
        case ("select", _): return try q.select(a.map(column))
        case ("where", 3) where a[2]["$query"] != nil: return try q.where(a[0].string!, a[1].string!, query(a[2]))
        case ("where", 3): return try q.where(a[0].string!, a[1].string!, value(a[2]))
        case ("where", 2): return try q.where(a[0].string!, value(a[1]))
        case ("where", _): return try q.where(cond(a[0]))
        case ("orWhere", 3) where a[2]["$query"] != nil: return try q.orWhere(a[0].string!, a[1].string!, query(a[2]))
        case ("orWhere", 3): return try q.orWhere(a[0].string!, a[1].string!, value(a[2]))
        case ("orWhere", 2): return try q.orWhere(a[0].string!, value(a[1]))
        case ("orWhere", _): return try q.orWhere(cond(a[0]))
        case ("near", _):
            return try q.near(a[0].string!, value(a[1]), ef: opt(a, 2, "ef")?.int, exact: opt(a, 2, "exact")?.bool ?? false)
        case ("rerank", _): return try q.rerank(a[0].string!, value(a[1]), candidates: opt(a, 2, "candidates")?.int)
        case ("match", _):
            return try q.match(a[0].string!, value(a[1]), fuzzyValue: opt(a, 2, "fuzzy"), prefixValue: opt(a, 2, "prefix"))
        case ("fuse", _): return try q.fuse(k: opt(a, 0, "k")?.int, candidates: opt(a, 0, "candidates")?.int)
        // One key as itself, several (or none) as the list they are.
        case ("group", 1): return try q.group(a[0].array.map { try $0.map(column) } ?? [column(a[0])])
        case ("group", _): return try q.group(a.map(column))
        // The tags and the ellipsis as the file holds them, a number too,
        // so a refusal of one is the JS builder's.
        case ("highlight", _): return try q.mark(highlight: a[0].string!, pre: opt(a, 1, "pre"), post: opt(a, 1, "post"))
        case ("snippet", _):
            return try q.mark(
                snippet: a[0].string!, words: a[1].int!, ellipsis: opt(a, 2, "ellipsis"), pre: opt(a, 2, "pre"),
                post: opt(a, 2, "post"))
        // The options as the file holds them, a bound that is no number too.
        case ("facet", _):
            return try q.facet(
                a[0].string!, top: opt(a, 1, "top")?.int, rangeValues: opt(a, 1, "ranges"),
                disjunctiveValue: opt(a, 1, "disjunctive"))
        case ("order", _):
            // A key is a field's name, or an expression: `.expr`, `.distance`.
            return try q.order(column(a[0]), a.count > 1 ? a[1].string! : "asc", collate: opt(a, 2, "collate")?.string)
        case ("limit", _): return try q.limit(a[0].int!)
        case ("offset", _): return try q.offset(a[0].int!)
        case ("require", _): return try q.require(a[0].int!, reason: opt(a, 1, "reason")?.string)
        case ("lookup", _):
            // A name, or a list of them: a key over several fields too.
            let names = { (v: Value?) in v.map { $0.string.map { [$0] } ?? $0.array!.map { $0.string! } } }
            // A column as itself, or a list of them: an aggregate, an expression too.
            let columns = { (v: Value?) throws -> [Column]? in try v.map { try $0.array?.map(column) ?? [column($0)] } }
            return try q.lookup(
                a[0].string!, on: names(opt(a, 1, "on")) ?? [], parentKey: names(opt(a, 1, "parentKey")),
                select: columns(opt(a, 1, "select")), group: columns(opt(a, 1, "group")),
                where: try opt(a, 1, "where").map(cond), required: opt(a, 1, "required")?.bool ?? false,
                order: sortKeys(opt(a, 1, "order")), limit: opt(a, 1, "limit")?.int, offset: opt(a, 1, "offset")?.int)
        default:
            Issue.record("no builder step \(op)")
            return q
        }
    }

    /// What the endpoints sent.
    actor Recorder {
        var sent: (String, [Value])?
        func record(_ text: String, _ params: [Value]) { sent = (text, params) }
    }

    /// A chain that starts with `call`: the name, the arguments (null or
    /// none: no arguments), `{claims}`; its one statement `toCall`. A list
    /// or a text as the arguments is a `Value` the builder refuses.
    static func calls(_ steps: [Value]) throws -> (String?, [Value]?, String?) {
        let a = steps[0]["args"]?.array ?? []
        let call = try Call.call(
            a[0].string!, a.count > 1 ? value(a[1]) : nil, claims: opt(a, 2, "claims").map(value))
        for s in steps.dropFirst() {
            guard s["op"]?.string == "toCall" else {
                Issue.record("no call step \(s["op"]?.string ?? "")")
                continue
            }
            let made = try call.toCall()
            return (made.text, made.params, nil)
        }
        return (nil, nil, "a chain ends with a statement")
    }

    static func run(_ steps: [Value]) async -> (String?, [Value]?, String?) {
        let recorder = Recorder()
        do {
            if steps[0]["op"]?.string == "call" { return try calls(steps) }
            var q = try Query.from(steps[0]["args"]![0]!.string!).bind { text, params in
                await recorder.record(text, params)
                if text.hasPrefix("put ") || text.hasPrefix("insert ") || text.hasPrefix("set ") || text.hasPrefix("del ") { return .affected(0) }
                if text.hasSuffix(" count") { return .rows(columns: ["count"], rows: [["count": 0]]) }
                return .rows(columns: [], rows: [])
            }
            for s in steps.dropFirst() {
                let op = s["op"]!.string!
                let a = s["args"]?.array ?? []
                let docs = { value(a[0]) }
                let all = { (at: Int) in opt(a, at, "all")?.bool ?? false }
                let absent = { opt(a, 1, "ifAbsent")?.bool ?? false }
                let require = { (at: Int) in opt(a, at, "require")?.int }
                let reason = { (at: Int) in opt(a, at, "reason")?.string }
                // JavaScript's `returning: true` is every field, `["*"]` here.
                let returning = { (at: Int) -> [String]? in
                    guard let r = opt(a, at, "returning") else { return nil }
                    if let b = r.bool { return b ? ["*"] : nil }
                    return r.array?.map { $0.string! }
                }
                var made: (text: String, params: [Value])?
                switch op {
                case "toFennecQL": made = try q.toFennecQL()
                case "toInsert":
                    made = try q.toInsert(docs(), ifAbsent: absent(), require: require(1), reason: reason(1), returning: returning(1))
                case "toInsertNew":
                    made = try q.toInsertNew(docs(), require: require(1), reason: reason(1), returning: returning(1))
                case "toUpdate":
                    made = try q.toUpdate(docs(), all: all(1), require: require(1), reason: reason(1), returning: returning(1))
                case "toUpsert":
                    made = try q.toUpsert(docs(), value(a[1]), require: require(2), reason: reason(2), returning: returning(2))
                case "toDelete": made = try q.toDelete(all: all(0), require: require(0), reason: reason(0), returning: returning(0))
                case "rows": _ = try await q.rows()
                case "first": _ = try await q.first()
                case "count": _ = try await q.count()
                case "explain": _ = try await q.explain()
                case "insert":
                    if let r = returning(1) {
                        _ = try await q.insertReturning(
                            docs(), returning: r, ifAbsent: absent(), require: require(1), reason: reason(1))
                    } else {
                        _ = try await q.insert(docs(), ifAbsent: absent(), require: require(1), reason: reason(1))
                    }
                case "insertNew":
                    if let r = returning(1) {
                        _ = try await q.insertNewReturning(docs(), returning: r, require: require(1), reason: reason(1))
                    } else {
                        _ = try await q.insertNew(docs(), require: require(1), reason: reason(1))
                    }
                case "update":
                    if let r = returning(1) {
                        _ = try await q.updateReturning(docs(), returning: r, all: all(1), require: require(1), reason: reason(1))
                    } else {
                        _ = try await q.update(docs(), all: all(1), require: require(1), reason: reason(1))
                    }
                case "upsert":
                    if let r = returning(2) {
                        _ = try await q.upsertReturning(docs(), value(a[1]), returning: r, require: require(2), reason: reason(2))
                    } else {
                        _ = try await q.upsert(docs(), value(a[1]), require: require(2), reason: reason(2))
                    }
                case "delete":
                    if let r = returning(0) {
                        _ = try await q.deleteReturning(returning: r, all: all(0), require: require(0), reason: reason(0))
                    } else {
                        _ = try await q.delete(all: all(0), require: require(0), reason: reason(0))
                    }
                default:
                    q = try step(q, op, a)
                    continue
                }
                if let made { return (made.text, made.params, nil) }
                let sent = await recorder.sent
                return (sent?.0, sent?.1, nil)
            }
            return (nil, nil, "a chain ends with a statement")
        } catch let e as FennecError {
            return (nil, nil, e.message)
        } catch {
            return (nil, nil, "\(error)")
        }
    }

    /// JSON compared by value: a number the file writes as 1 and the builder
    /// holds as 1.0 is one number to the engine.
    static func same(_ a: Value, _ b: Value) -> Bool {
        if let x = a.double, let y = b.double { return x == y }
        if let x = a.array, let y = b.array { return x.count == y.count && zip(x, y).allSatisfy(same) }
        if let x = a.object, let y = b.object {
            return x.count == y.count && x.allSatisfy { k, v in y[k].map { same(v, $0) } ?? false }
        }
        return a == b
    }

    // ------------------------------------------------- against the engine

    struct Folded: Codable, Equatable { let count: Int }

    @Test func theBuilderAnswersAsTheText() async throws {
        let db = try Fennec.memory()
        try await db.execute(
            "create collection shelf (title text, year int @sorted, lang text @hash, tags [text], body text @text, embed vector<3> @hnsw(cosine)); create collection notes (doc_id int @hash, stars int)"
        )
        let shelf = try db.from("shelf")
        #expect(
            try await shelf.insert([
                ["title": "Night at the oasis", "year": 2024, "lang": "en", "tags": ["desert"],
                 "body": "a night under the stars at the oasis", "embed": .floats([0.1, 0.2, 0.3])] as Value,
                ["title": "Dunes", "year": 2021, "lang": "en", "tags": ["desert", "sand"], "body": "dunes move with the wind",
                 "embed": .floats([0.9, 0.1, 0])],
                ["title": "Kum", "year": 2023, "lang": "tr", "tags": ["sand"], "body": "kum ve rüzgar",
                 "embed": .floats([0.2, 0.8, 0.1])],
            ] as Value) == 3)
        try await db.from("notes").insert([["doc_id": 1, "stars": 5], ["doc_id": 1, "stars": 3], ["doc_id": 3, "stars": 4]] as Value)
        let v: [Float] = [0.1, 0.2, 0.3]
        let pairs: [(Query, String, [any FennecValue])] = [
            (try shelf.select("title").where("year", ">=", 2022).order("year", "desc"),
             "get shelf select title where year >= $1 order year desc", [2022]),
            (try shelf.select("title").where(["lang": "en", "tags": ["has": "sand"]]),
             "get shelf select title where lang = $1 and tags has $2", ["en", "sand"]),
            (try shelf.select("title").where(.or(.cmp("lang", "=", "tr"), .cmp("year", "<", 2022))).order("title"),
             "get shelf select title where lang = $1 or year < $2 order title asc", ["tr", 2022]),
            (try shelf.select("title").near("embed", v).limit(2), "get shelf select title near embed $1 limit $2", [v, 2]),
            (try shelf.select("title").match("body", "oasis stars"), "get shelf select title match body $1", ["oasis stars"]),
            (try shelf.select("title").where("id", "in", [1, 3]).lookup("notes", on: "doc_id", select: ["stars"], order: [SortKey("stars", "desc")]),
             "get shelf select title where id in [$1, $2] lookup notes on doc_id select stars order stars desc", [1, 3]),
            (try shelf.select("lang", "count(*)").group("lang").order("lang"),
             "get shelf select lang, count(*) group lang order lang asc", []),
        ]
        for (q, text, params) in pairs {
            #expect(try q.toFennecQL().text == text)
            let got = try await q.rows()
            #expect(!got.isEmpty, "\(text)")
            #expect(got == (try await db.run(text, params: params.map { try $0.fennecValue() }).rows), "\(text)")
        }
        #expect(try await shelf.where("lang", "en").count() == 2)
        #expect(try await shelf.order("year").first()?["title"] == "Dunes")
        #expect(try await shelf.where("lang", "xx").first() == nil)
        #expect(!(try await shelf.near("embed", v).limit(1).explain()).isEmpty)
        // Bare, the `or` of the raw took the English rows with the Turkish one.
        #expect(try await shelf.where("lang", "tr").where(.raw("year = ? or year = ?", 2023, 2021)).count() == 1)
        // `D%` is what begins with a D; `contains` finds the text anywhere.
        for (op, text, n) in [("like", "D%", 1), ("like", "d%", 0), ("contains", "D%", 0), ("contains", "D", 1), ("~", "u", 2)] {
            #expect(try await shelf.where("title", op, text).count() == n, "\(op) \(text)")
        }
        // A limit picks the rows an ungrouped aggregate folds, so the one
        // `first` added counted one row of three; one the caller wrote stays theirs.
        let folded = try shelf.select("count(*)", "sum(year)")
        #expect(try await folded.first() == ["count": 3, "sum(year)": 6068])
        #expect(try await folded.first(as: Folded.self) == Folded(count: 3))
        #expect(try await folded.order("year", "desc").limit(2).first() == ["count": 2, "sum(year)": 4047])
        #expect(try await shelf.select("lang", "count(*)").group("lang").order("lang").first() == ["lang": "en", "count": 2])
        #expect(try await shelf.where("lang", "tr").update(["year": 2025] as Value) == 1)
        await #expect(throws: FennecError.self) { try await shelf.delete() }
        #expect(try await shelf.where("year", "<", 2022).delete() == 1)
        #expect(try await shelf.delete(all: true) == 2)
        #expect(try await shelf.count() == 0)
        try await db.close()
    }

    // A job queue's claim through the engine: order and limit pick the
    // rows, updateReturning answers them as written, deleteReturning as
    // they were.
    //
    // A job is ready by an instant the test holds, not by now(): a lease
    // of now() + a minute runs out whenever a minute passes between two
    // claims, and an iOS simulator's run once stalled 75 s between them,
    // the second claim taking a job the first held. now() writes the
    // leases still, every one of them past that instant.
    @Test func aClaimAnswersTheRowsItTook() async throws {
        let db = try Fennec.memory()
        try await db.execute("create collection jobs (n int, run_at timestamp @sorted, owner text, attempts int)")
        let jobs = try db.from("jobs")
        try await jobs.insert([
            ["n": 1, "run_at": 1, "attempts": 0] as Value, ["n": 2, "run_at": 2, "attempts": 0],
            ["n": 3, "run_at": 3, "attempts": 0],
        ] as Value)
        // Past every job's run_at (milliseconds since the epoch).
        let ready = 1000
        func claim(_ owner: String) async throws -> [Row] {
            try await jobs.where(.raw("run_at <= ?", ready)).order("run_at").limit(2).updateReturning(
                ["owner": .string(owner), "run_at": .expr("now() + ?", 60000), "attempts": .inc(1)] as Value,
                returning: ["id", "n", "attempts"])
        }
        let first = try await claim("w1")
        #expect(first.map { $0["n"]?.int } == [1, 2])
        #expect(first.first?["attempts"]?.int == 1)
        #expect(try await claim("w2").map { $0["n"]?.int } == [3])
        #expect(try await claim("w3").isEmpty)
        let popped = try await jobs.order("n", "desc").limit(1).deleteReturning()
        #expect(popped.first?["owner"] == "w2")
        await #expect(throws: FennecError.self) {
            try await jobs.where("n", 1).where("owner", "w2").delete(require: 1)
        }
        #expect(try await jobs.where("n", 1).where("owner", "w1").delete(require: 1) == 1)
        try await db.close()
    }

    /// An `or` of a list the code makes, as one of a user's teams is: a
    /// variadic alone took no list, and a fold from `.or()` holds one of none.
    @Test func orAndAndTakeAList() throws {
        let docs = try Query.from("docs").where("owner", "ada")
        func seen(_ teams: [String]) throws -> (text: String, params: [Value]) {
            try docs.where(.or(teams.map { ["team": .string($0)] })).toFennecQL()
        }
        #expect(try seen(["a", "b"]).text == "get docs where owner = $1 and (team = $2 or team = $3)")
        #expect(try seen(["a"]).params == ["ada", "a"])
        for none in [{ try seen([]) }, { try docs.where(.or()).toFennecQL() }, { try docs.where(.or([])).toDelete() }] {
            #expect(throws: FennecError.builder("`or` takes at least one condition")) { _ = try none() }
        }
        #expect(try docs.where(.and([.cmp("a", ">", 1), .raw("b = 2")])).toFennecQL().text == "get docs where owner = $1 and a > $2 and (b = 2)")
        // Of none, `and` is no condition.
        #expect(try docs.where(.and([])).toFennecQL().text == "get docs where owner = $1")
    }

    /// The list of the fields a user may see, empty, showed them all.
    @Test func selectOfAnEmptyListIsRefused() throws {
        let docs = try Query.from("docs").select("title")
        let none: [String] = [], columns: [Column] = []
        for made in [
            { try docs.select(none) }, { try docs.select(columns) }, { try docs.lookup("notes", on: "doc_id", select: []) },
        ] {
            #expect(throws: FennecError.builder("select names the fields it answers, one at least: '*' is every one")) { _ = try made() }
        }
        for all in [try docs.select(), try docs.select("*"), try docs.select(["*"])] {
            #expect(try all.toFennecQL().text == "get docs")
        }
    }

    /// Inside a value there is no text for them to be, nor as a filter's:
    /// a json field held the object each is made of, its NUL key and all,
    /// and `run` sent it as any other.
    @Test func whatIsTheStatementsTextIsNoValue() async throws {
        let db = try Fennec.memory()
        try await db.execute("create collection docs (n int, at timestamp, tags [text], meta json)")
        let docs = try db.from("docs")
        #expect(try await docs.insert(["id": 1, "n": 1] as Value) == 1)
        let kept = try await db.query("get docs")
        for (v, what) in noValues {
            let words = FennecError.builder("this object cannot be used as a fennecdb value (\(what))")
            let made: [() async throws -> Any] = [
                { try docs.toInsert(["meta": [v]] as Value) },
                { try docs.where("id", 1).toUpdate(["meta": ["at": v]] as Value) },
                { try docs.where("tags", "has", [v]).toDelete() },
                { try docs.near("v", [v]).toFennecQL() },
                { try await db.run("put docs {id: 1, meta: $1}", v) },
                { try await db.run("put docs $1", [["id": 1, "meta": [v]]] as Value) },
            ]
            for (i, make) in made.enumerated() { await #expect(throws: words, "\(i)") { _ = try await make() } }
        }
        #expect(throws: FennecError.builder("this object cannot be used as a fennecdb value (an expr() where a plain value goes)")) {
            try docs.where("at", ">=", .expr("now()") as Value).toDelete()
        }
        #expect(try await db.query("get docs") == kept)
        #expect(try await docs.where("id", 1).update(["n": .inc(1), "at": .expr("now()")] as Value) == 1)
        try await db.close()
    }

    @Test func aQueryIsAValueToBranchFrom() throws {
        let b = try Query.from("articles").where("year", ">=", 2024)
        #expect(try b.toFennecQL().text == "get articles where year >= $1")
        #expect(try b.where("tags", "has", "rust").toFennecQL().text == "get articles where year >= $1 and tags has $2")
        #expect(try b.limit(3).toFennecQL().text == "get articles where year >= $1 limit $2")
        #expect(b.reads == ["articles"])
        #expect(try b.lookup("notes", on: "article_id").reads == ["articles", "notes"])
        #expect(try b.where(.raw("id in (get x select id)")).reads == nil)
    }
}
