// A replica against a real fennec-server the tests start (Servers.swift):
// macOS alone, since the iOS simulator's tests cannot start a process.
#if os(macOS)
    import Foundation
    import Testing

    @testable import FennecDB

    /// Waits until `done` holds, or fails after ten seconds.
    func eventually(_ what: String, _ done: () async throws -> Bool) async throws {
        for _ in 0..<1000 {
            if try await done() { return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
        Issue.record("timed out waiting for \(what)")
    }

    let open = Shape("tasks", where: ["status": "open"], key: "key")

    /// The replica offline before the next write: `setOnline` puts the
    /// signal on the sync's queue, and an event already on it -- a
    /// stream's bytes, a status -- runs the engine first, which sends what
    /// a write made meanwhile queued. The insert went out and was refused
    /// before the read that was to find it, 3 runs in 300 of four strict
    /// runs at once beside four busy loops (and once on CI's macOS), none
    /// in 300 since: `refresh` returns once the queue has reached the signal.
    func offline(_ db: Fennec) async throws {
        db.replica!.setOnline(false)
        #expect(await db.replica!.refresh().state == .offline)
    }

    func titles(_ db: Fennec) async throws -> [String] {
        try await db.from("tasks").select("title").order("title").rows().compactMap { $0["title"]?.string }
    }

    @Suite(.serialized) struct Sync {
        @Test func theSeedFillsTheReplicaWithTheShape() async throws {
            let s = try await Server("seed")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-seed"))
            await db.replica!.ready()
            #expect(try await titles(db) == ["one", "two"])
            #expect(db.replica!.status.state == .online)
            // Reads are the file's: the server gone, they go on.
            try await s.kill()
            #expect(try await db.from("tasks").count() == 2)
            try await db.close()
        }

        /// The schemas' answer and a stream's refusal each go on past the
        /// figure: given up there, the connection let go, as no answer
        /// naming it, and asked again -- read whole, a body that never
        /// ended grew until the app ran out of memory. A stub on loopback,
        /// the figure shortened.
        @Test func anAnswerPastTheFigureIsGivenUpAndAskedAgain() async throws {
            let collections = #"[{"name":"tasks","fields":[{"name":"key","type":"text","index":"unique","required":false},{"name":"title","type":"text","index":null,"required":false},{"name":"status","type":"text","index":"hash","required":false},{"name":"priority","type":"int","index":null,"required":false}]}]"#
            let s = try Stub(.flood(200), .answer(200, collections), .flood(503), .hold)
            defer { s.close() }
            let most = Replica.answerMost
            Replica.answerMost = 64 * 1024
            defer { Replica.answerMost = most }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-flood"))
            let said = Said()
            let watching = Task {
                for await st in db.replica!.statuses() { if let m = st.error?.message { said.add(m) } }
            }
            try await eventually("each asked again") { s.seen.count >= 4 }
            let lines = s.seen.map { $0.head[""] ?? "" }
            #expect(lines[0].hasPrefix("GET /collections ") && lines[1].hasPrefix("GET /collections "))
            #expect(lines[2].hasPrefix("GET /tasks/changes?") && lines[3].hasPrefix("GET /tasks/changes?"))
            try await eventually("the figure named twice") { said.all.filter { $0.contains("an answer past 128 MiB") }.count >= 2 }
            watching.cancel()
            try await db.close()
        }

        /// What a status said, kept across tasks.
        final class Said: @unchecked Sendable {
            private let lock = NSLock()
            private var said: [String] = []
            func add(_ m: String) {
                lock.lock()
                said.append(m)
                lock.unlock()
            }
            var all: [String] {
                lock.lock()
                defer { lock.unlock() }
                return said
            }
        }

        /// What a provider whose issuer is out of reach throws.
        struct Unreachable: LocalizedError {
            var errorDescription: String? { "the issuer is out of reach" }
        }

        /// A 401 hands the provider why -- no token sent (`hadToken` false)
        /// -- and the status says the same while the sync waits. A provider
        /// that threw, its issuer out of reach, is named by the status --
        /// its `token` failed, its error why -- and asked again at
        /// `resume()`; the token it hands over then refused too, it is
        /// asked once more after a wait, as `attempt` 2.
        @Test func aTokenProviderIsHandedWhyATokenIsWanted() async throws {
            let s = try await Server("token", token: "right")
            defer { s.stop() }
            let asked = Box<[TokenRefusal]>([])
            let db = try await Fennec.sync(
                url: s.url, shapes: [open], path: try scratch("sync-token"),
                tokenProvider: { refusal in
                    var n = 0
                    asked.set {
                        n = $0.count + 1
                        return $0 + [refusal]
                    }
                    switch n {
                    case 1: throw Unreachable()
                    case 2: return "wrong"
                    default: return "right"
                    }
                })
            let first = TokenRefusal(hadToken: false, attempt: 1)
            try await eventually("the first ask") { asked.get().count == 1 }
            try await eventually("the status naming the provider's failure") {
                await db.replica!.refresh().error?.message == "the token provider failed: the issuer is out of reach"
            }
            #expect(db.replica!.status.token == TokenWait(stage: .failed, refusal: first))
            db.replica!.resume()
            await db.replica!.ready()
            #expect(asked.get() == [first, first, TokenRefusal(hadToken: true, attempt: 2)])
            #expect(asked.get().allSatisfy { !$0.expired })
            #expect(TokenRefusal(errorCode: "token_expired").expired)
            #expect(await db.replica!.refresh().token == nil)
            #expect(try await titles(db) == ["one", "two"])
            try await db.close()
        }

        /// A provider at work is called once: `resume()` while it is asks
        /// nothing, nor does the ask after the app's own token, refused,
        /// waited for -- the provider's answer answers it, and the replica
        /// goes on.
        @Test func aTokenProviderAtWorkIsCalledOnce() async throws {
            let s = try await Server("token-once", token: "right")
            defer { s.stop() }
            let asked = Box<[TokenRefusal]>([])
            let released = Box(false)
            let db = try await Fennec.sync(
                url: s.url, shapes: [open], path: try scratch("sync-token-once"),
                tokenProvider: { refusal in
                    asked.set { $0 + [refusal] }
                    for _ in 0..<2000 where !released.get() { try await Task.sleep(nanoseconds: 10_000_000) }
                    return "right"
                })
            try await eventually("the first ask") { asked.get().count == 1 }
            db.replica!.resume()
            db.replica!.setToken("wrong")
            try await eventually("the ask after the wait") {
                await db.replica!.refresh().token == TokenWait(stage: .asked, refusal: TokenRefusal(hadToken: true, attempt: 2))
            }
            db.replica!.resume()
            released.set { _ in true }
            await db.replica!.ready()
            #expect(asked.get() == [TokenRefusal(hadToken: false, attempt: 1)])
            #expect(try await titles(db) == ["one", "two"])
            try await db.close()
        }

        /// A provider still at work -- waiting on a sign-in that never comes
        /// -- has its task cancelled by the close, where it went on after
        /// it, holding the replica.
        @Test func aTokenProviderAtWorkIsCancelledByTheClose() async throws {
            let s = try await Server("token-close", token: "right")
            defer { s.stop() }
            let asked = Box(false)
            let cancelled = Box(false)
            let db = try await Fennec.sync(
                url: s.url, shapes: [open], path: try scratch("sync-token-close"),
                tokenProvider: { _ in
                    asked.set { _ in true }
                    while !Task.isCancelled { try? await Task.sleep(nanoseconds: 10_000_000) }
                    cancelled.set { _ in true }
                    throw CancellationError()
                })
            try await eventually("the ask") { asked.get() }
            try await db.close()
            try await eventually("the provider cancelled") { cancelled.get() }
        }

        /// A wait begun after the close ends at once: `pushed()` with a
        /// write still pending asked for its watcher once the stop had
        /// finished every one there was, and waited for good. The time
        /// limit stands for the hang the test is about.
        @available(macOS 13, *)
        @Test(.timeLimit(.minutes(1))) func aWaitBegunAfterTheCloseEnds() async throws {
            let s = try await Server("wait-close")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-wait-close"))
            await db.replica!.ready()
            try await offline(db)
            try await db.from("tasks").insert(["title": "kept", "status": "open"] as Value)
            let replica = db.replica!
            #expect(await replica.refresh().pending == 1)
            try await db.close()
            await replica.pushed()
            await replica.ready()
            var seen: [Int] = []
            for await st in replica.statuses() { seen.append(st.pending) }
            #expect(seen == [1])
            for await r in replica.refusals() { Issue.record("a refusal after the close: \(r)") }
        }

        /// A close with the statuses and the refusals still listened to, as
        /// a screen that shows them does until it goes: each stream was
        /// ended under the lock its own end takes, so the close never came
        /// back, nor a reopening after it.
        @Test func aCloseEndsTheStreamsStillListenedTo() async throws {
            let s = try await Server("listen-close")
            defer { s.stop() }
            let path = try scratch("sync-listen-close")
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: path)
            await db.replica!.ready()
            let (statuses, refusals) = (db.replica!.statuses(), db.replica!.refusals())
            let ended = Box(0)
            Task {
                for await _ in statuses {}
                ended.set { $0 + 1 }
            }
            Task {
                for await _ in refusals {}
                ended.set { $0 + 1 }
            }
            let closed = Box(false)
            Task {
                try await db.close()
                closed.set { _ in true }
            }
            try await eventually("the close") { closed.get() }
            try await eventually("both streams' end") { ended.get() == 2 }
            guard closed.get() else { return }
            try await Fennec.open(path: path).close()
        }

        @Test func aLiveQueryRunsAgainOnAServerWrite() async throws {
            let s = try await Server("live")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-live"))
            await db.replica!.ready()
            let seen = Box<[[String]]>([])
            let reader = Task {
                for try await rows in db.live(try db.from("tasks").select("title").order("title")) {
                    seen.set { $0 + [rows.compactMap { $0["title"]?.string }] }
                }
            }
            try await eventually("the first rows") { seen.get().count == 1 }
            try await s.run(#"put tasks {key: "d", title: "four", status: "open"}"#)
            try await eventually("the server's write") { seen.get().last == ["four", "one", "two"] }
            reader.cancel()
            try await db.close()
        }

        @Test func anOptimisticWriteShowsAtOnceAndLands() async throws {
            let s = try await Server("optimistic")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-optimistic"))
            await db.replica!.ready()
            // Offline, nothing is sent: the server's answer cannot replace
            // the row before it is read (see aRefusedWriteIsPutBack).
            try await offline(db)
            try await db.from("tasks").insert(["title": "new", "status": "open", "priority": 2] as Value)
            // At once, under a temporary id.
            let row = try await db.from("tasks").where("title", "new").first()
            #expect((row?["id"]?.int ?? 0) >= 1 << 52)
            db.replica!.setOnline(true)
            await db.replica!.pushed()
            try await eventually("the server's copy in place of the temporary row") {
                let rows = try await db.from("tasks").where("title", "new").rows()
                return rows.count == 1 && (rows[0]["id"]?.int ?? 0) < 1 << 52
            }
            #expect(try await s.run(#"get tasks where title = "new""#).rows.count == 1)
            // An update and a delete go the same way.
            try await db.from("tasks").where("key", "a").update(["title": "ONE"] as Value)
            try await db.from("tasks").where("key", "b").delete()
            await db.replica!.pushed()
            #expect(try await s.run(#"get tasks where title = "ONE""#).rows.count == 1)
            #expect(try await s.run(#"get tasks where key = "b""#).rows.isEmpty)
            try await db.close()
        }

        /// `insertNew` is FennecQL's `insert`, which the replica's state
        /// machine applies as an insert (integrations/sync-scenarios.json):
        /// an id the replica holds is refused here, nothing sent, and one
        /// only the server holds is its 409, the row put back.
        @Test func anInsertNewOfAHeldIdIsRefusedAndPutBack() async throws {
            let s = try await Server("insertnew")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-insertnew"))
            await db.replica!.ready()
            let refusals = db.replica!.refusals()
            let refused = Box<[Refusal]>([])
            let reader = Task {
                for await r in refusals { refused.set { $0 + [r] } }
            }
            try await offline(db)
            // Row 1 is in the replica: refused at once, where `insert` would write over it.
            await #expect(throws: FennecError.self) {
                try await db.from("tasks").insertNew(["id": 1, "key": "x", "title": "again", "status": "open"] as Value)
            }
            #expect(try await titles(db) == ["one", "two"])
            #expect(await db.replica!.refresh().pending == 0)
            // Row 3 is the server's alone (closed, outside the shape): taken here, refused there.
            #expect(try await db.from("tasks").insertNew(["id": 3, "key": "y", "title": "taken", "status": "open"] as Value) == 1)
            #expect(try await titles(db) == ["one", "taken", "two"])
            db.replica!.setOnline(true)
            try await eventually("the refusal") { !refused.get().isEmpty }
            #expect(refused.get().first?.status == 409)
            reader.cancel()
            try await eventually("the write put back") { try await titles(db) == ["one", "two"] }
            try await db.close()
        }

        @Test func aRefusedWriteIsPutBack() async throws {
            let s = try await Server("refused")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-refused"))
            await db.replica!.ready()
            let refusals = db.replica!.refusals()
            let refused = Box<[Refusal]>([])
            let reader = Task {
                for await r in refusals { refused.set { $0 + [r] } }
            }
            // Offline, nothing is sent, so the row is read before the server
            // can refuse it: online, the 409 could come back and the row be
            // put back before the read, as it was in the Kotlin test on a
            // loaded runner.
            try await offline(db)
            // The server's key is @unique; the replica's a plain hash.
            try await db.from("tasks").insert(["key": "a", "title": "dup", "status": "open"] as Value)
            #expect(try await titles(db) == ["dup", "one", "two"])
            db.replica!.setOnline(true)
            try await eventually("the refusal") { !refused.get().isEmpty }
            #expect(refused.get().first?.status == 409)
            #expect(refused.get().first?.quota == nil)
            reader.cancel()
            try await eventually("the write put back") { try await titles(db) == ["one", "two"] }
            #expect(db.replica!.status.error?.status == 409)
            #expect(await db.replica!.refresh().pending == 0)
            try await db.close()
        }

        /// A require's reason goes with its write, and comes back with the
        /// refusal that puts it back; one the replica finds unmet says it
        /// at once, nothing sent.
        @Test func aRequiresReasonComesBackWithItsRefusal() async throws {
            let s = try await Server("reason")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-reason"))
            await db.replica!.ready()
            let refusals = db.replica!.refusals()
            let refused = Box<[Refusal]>([])
            let reader = Task {
                for await r in refusals { refused.set { $0 + [r] } }
            }
            do {
                try await db.from("tasks").where("key", "zzz").delete(require: 1, reason: "no such task")
                Issue.record("a require the replica finds unmet was taken")
            } catch let e as FennecError {
                #expect(e.code == .unmet && e.reason == "no such task", "\(e)")
            }
            // Offline, the server's row goes while the replica still holds
            // it: the write's count is met here and not there, whichever of
            // the stream and the write the server meets first.
            try await offline(db)
            try await s.run(#"del tasks where key = "a""#)
            try await db.from("tasks").where("key", "a").update(
                ["title": "X"] as Value, require: 1, reason: "the task was taken")
            db.replica!.setOnline(true)
            try await eventually("the refusal") { !refused.get().isEmpty }
            #expect(refused.get().first?.status == 412)
            #expect(refused.get().first?.reason == "the task was taken")
            reader.cancel()
            try await eventually("the write put back") { try await titles(db) == ["two"] }
            try await db.close()
        }

        @Test func aWriteATenantsQuotaRefusesIsPutBackAndTheDeleteBehindItGoes() async throws {
            // A tenant node holding each tenant to the three rows it has.
            let s = try await Server("quota", tenantRows: 3)
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-quota"))
            await db.replica!.ready()
            let refusals = db.replica!.refusals()
            let refused = Box<[Refusal]>([])
            let reader = Task {
                for await r in refusals { refused.set { $0 + [r] } }
            }
            // Offline, so both are made before the server answers either.
            try await offline(db)
            try await db.from("tasks").insert(["key": "d", "title": "four", "status": "open"] as Value)
            try await db.from("tasks").where("key", "b").delete()
            #expect(try await titles(db) == ["four", "one"])
            db.replica!.setOnline(true)
            try await eventually("the refusal") { !refused.get().isEmpty }
            #expect(refused.get().first?.status == 507)
            #expect(refused.get().first?.quota == "rows")
            reader.cancel()
            // The insert put back, and the delete behind it landed.
            try await eventually("the queue answered") { await db.replica!.refresh().pending == 0 }
            #expect(try await titles(db) == ["one"])
            #expect(db.replica!.status.error?.quota == "rows")
            #expect(try await s.run(#"get tasks where key = "b""#).rows.isEmpty)
            try await db.close()
        }

        @Test func aServerKilledAndStartedAgainIsCaughtUpWith() async throws {
            let s = try await Server("restart")
            defer { s.stop() }
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-restart"))
            await db.replica!.ready()
            try await s.kill()
            try await eventually("offline") { db.replica!.status.state == .offline }
            // A write while it is down waits in the file.
            try await db.from("tasks").insert(["title": "while down", "status": "open"] as Value)
            #expect(await db.replica!.refresh().pending == 1)
            try await s.restart()
            try await s.run(#"put tasks {key: "e", title: "after", status: "open"}"#)
            db.replica!.resume()
            try await eventually("caught up both ways") {
                try await titles(db) == ["after", "one", "two", "while down"] && db.replica!.status.pending == 0
            }
            #expect(try await s.run(#"get tasks where title = "while down""#).rows.count == 1)
            try await db.close()
        }

        @Test func pendingWritesOutliveAReopen() async throws {
            let s = try await Server("reopen")
            defer { s.stop() }
            let path = try scratch("sync-reopen")
            var db = try await Fennec.sync(url: s.url, shapes: [open], path: path)
            await db.replica!.ready()
            try await s.kill()
            try await db.from("tasks").insert(["title": "kept", "status": "open"] as Value)
            try await db.from("tasks").where("key", "a").update(["title": "ONE"] as Value)
            #expect(await db.replica!.refresh().pending == 2)
            try await db.close()

            db = try await Fennec.sync(url: s.url, shapes: [open], path: path)
            #expect(await db.replica!.refresh().pending == 2)
            #expect(try await titles(db) == ["ONE", "kept", "two"])
            try await s.restart()
            db.replica!.resume()
            try await eventually("the queue sent") { db.replica!.status.pending == 0 }
            #expect(try await s.run(#"get tasks where title = "kept""#).rows.count == 1)
            #expect(try await s.run(#"get tasks where title = "ONE""#).rows.count == 1)
            try await eventually("the server's copies") {
                try await db.from("tasks").rows().allSatisfy { ($0["id"]?.int ?? 0) < 1 << 52 }
            }
            try await db.close()
        }

        /// A replica holds its shapes' rows, not its server's statements: a
        /// local `call` is refused in the sync's words -- a statement the
        /// server has, one it has not, with claims -- as `create statement`
        /// is, nothing queued for the server; its HTTP client runs the
        /// call, and what it writes comes back through the shape.
        @Test func aSyncedDatabaseRefusesACallAndTheServersClientRunsIt() async throws {
            let s = try await Server("callrefused")
            defer { s.stop() }
            try await s.run("create statement titles() public as get tasks select title where status = 'open' order title")
            try await s.run("create statement add($key text, $title text) public as insert tasks {key: $key, title: $title, status: 'open'} returning id")
            let db = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-call"))
            await db.replica!.ready()

            var refusals: [FennecError?] = []
            refusals.append(await refusal { try await db.call("titles") })
            refusals.append(await refusal { try await db.call("add", ["key": "d", "title": "four"]) })
            refusals.append(await refusal { try await db.call("nosuch", claims: ["sub": "alice"]) })
            refusals.append(await refusal { try await db.run("create statement more() public as get tasks select key") })
            for refused in refusals {
                #expect(refused?.code == .query)
                #expect(refused?.message.contains("a synced database runs no named statement") == true, "\(refused?.message ?? "")")
            }
            #expect(await db.replica!.refresh().pending == 0)
            #expect(try await titles(db) == ["one", "two"])

            // The server's client runs it; the shape brings the row.
            let remote = Fennec.connect(url: s.url)
            #expect(try await remote.call("add", ["key": "d", "title": "four"]).rows.count == 1)
            #expect(try await remote.call("titles", read: true).rows.compactMap { $0["title"]?.string } == ["four", "one", "two"])
            try await eventually("the call's row in the shape") { try await titles(db) == ["four", "one", "two"] }
            try await db.close()
        }

        /// The Swift tab's "over HTTP" lines on languages.html, as written
        /// there but for the server's address, and the read the home page's
        /// Swift session ends with.
        @Test func theDocsExampleOverHTTP() async throws {
            let s = try await Server("docs")
            defer { s.stop() }
            try await s.run("create collection if not exists docs (title text @text, year int @sorted)")
            try await s.run(#"put docs {title: "Night at the oasis", year: 2024}"#)

            let remote = Fennec.connect(url: s.url, token: "secret")
            try await remote.execute("put docs {title: $1, year: $2}", "Dunes", 2021)
            let recent = try await remote.from("docs").select("title", "year").where("year", ">=", 2020).order("year", "desc").limit(5).rows()
            #expect(recent.compactMap { $0["title"]?.string } == ["Night at the oasis", "Dunes"])

            let rows = try await remote.query("get docs select title, year where year >= $1 order year desc limit $2", 2020, 5)
            #expect(rows == recent)
        }

        @Test func connectRunsEveryQueryOnTheServer() async throws {
            let s = try await Server("connect")
            defer { s.stop() }
            let db = Fennec.connect(url: s.url)
            let rows = try await db.from("tasks").where("status", "open").order("priority", "desc").rows()
            #expect(rows.compactMap { $0["title"]?.string } == ["two", "one"])
            #expect(try await db.from("tasks").insert(["key": "z", "title": "remote"] as Value) == 1)
            #expect(try await db.from("tasks").count() == 4)
            await #expect(throws: FennecError.self) {
                try await db.from("tasks").insert(["key": "z", "title": "again"] as Value)
            }
        }

        /// A batch lands whole or not at all, says which statement stopped
        /// it, and under an idempotency key lands once.
        @Test func connectBatchesAndKeysWrites() async throws {
            let s = try await Server("batch")
            defer { s.stop() }
            let db = Fennec.connect(url: s.url)
            let tasks = try db.from("tasks")
            let out = try await db.batch([
                try tasks.toInsert(["key": "d", "title": "four"] as Value),
                try tasks.where("key", "a").toUpdate(["priority": 9] as Value, require: 1),
                try tasks.where("priority", ">=", 5).order("priority").select("key").toFennecQL(),
            ])
            #expect(out.results.count == 3)
            #expect(out.results[0].affected == 1)
            #expect(out.results[2].rows.compactMap { $0["key"]?.string } == ["b", "a"])
            #expect(out.seq != nil && out.seq == db.seq && !out.replayed)

            do {
                _ = try await db.batch([
                    try tasks.toInsert(["key": "e", "title": "five"] as Value),
                    try tasks.where("key", "nobody").toDelete(require: 1, reason: "nobody there"),
                ])
                Issue.record("an unmet batch was answered")
            } catch let e as FennecError {
                #expect(e.code == .unmet && e.status == 412 && e.at == 1 && e.completed == 0)
                // The statement's own words, which stay put where `at` moves.
                #expect(e.reason == "nobody there")
            }
            #expect(try await tasks.count() == 4)

            let keyed = db.withIdempotencyKey("batch-1")
            let stmts = [try tasks.toInsert(["key": "f", "title": "six"] as Value)]
            #expect(try await keyed.batch(stmts).replayed == false)
            #expect(try await keyed.batch(stmts).replayed == true)
            #expect(try await db.from("tasks").insert(["key": "g"] as Value) == 1)
            #expect(try await keyed.from("tasks").count() == 6)
            _ = try await db.run(#"put tasks {key: "h"}"#, params: [], idempotencyKey: "put-1")
            _ = try await db.run(#"put tasks {key: "h"}"#, params: [], idempotencyKey: "put-1")
            #expect(try await tasks.count() == 7)
            do {
                _ = try await db.run(#"put tasks {key: "i"}"#, params: [], idempotencyKey: "put-1")
                Issue.record("a key sent with another request was answered")
            } catch let e as FennecError {
                #expect(e.status == 422 && e.at == nil)
            }
            // An empty key is one the server refuses, never a write sent as
            // one that may run twice.
            for e in [
                await refusal { try await db.withIdempotencyKey("").run(#"put tasks {key: "j"}"#) },
                await refusal { try await db.run(#"put tasks {key: "j"}"#, params: [], idempotencyKey: "") },
            ] {
                #expect(e?.status == 400 && e?.message.contains("an Idempotency-Key is 1 to 255 bytes") == true, "\(e as Any)")
            }
            #expect(try await tasks.count() == 7)
        }

        /// The server keeps 64 KB of an answer with its key, and past them a
        /// note in its place: it was a write of no rows and a batch of no
        /// results, nothing saying so.
        @Test func aWriteSentAgainWhoseAnswerWasNotKeptSaysThatItLanded() async throws {
            let s = try await Server("kept")
            defer { s.stop() }
            let db = Fennec.connect(url: s.url)
            _ = try await db.run("create collection docs (n int, body text)")
            let body = String(repeating: "x", count: 500)
            let docs = Value.array((0..<200).map { ["n": .int($0), "body": .string(body)] as Value })
            let isNote = { (s: String?) in
                s?.hasPrefix("the first answer was 1") == true && s?.hasSuffix(" bytes, more than is kept") == true
            }

            let stmts: [(text: String, params: [Value])] = [("put docs {n: -1}", []), ("put docs $1 returning *", [docs])]
            let first = try await db.batch(stmts, idempotencyKey: "load")
            #expect(first.results.count == 2 && first.results[1].rows.count == 200)
            #expect(!first.replayed && first.note == nil)
            // A bulk load that never reads its answer goes on, told all the same.
            let again = try await db.batch(stmts, idempotencyKey: "load")
            #expect(again.results.isEmpty && again.replayed && again.seq == first.seq)
            #expect(isNote(again.note), "\(again)")
            #expect(try await db.from("docs").count() == 201)

            // Asked for rows, a statement has none to give: an error whose
            // words and status say that the write landed.
            let words = "the write landed the first time, and its rows are not kept: "
            let writes: [(String, (FennecRemote) async throws -> Int)] = [
                ("run", { try await $0.run("set docs {n: 7} where true returning *").rows.count }),
                ("the builder", { try await $0.from("docs").where("n", ">=", -1).updateReturning(["n": 8] as Value).count }),
            ]
            for (what, write) in writes {
                let keyed = db.withIdempotencyKey(what)
                #expect(try await write(keyed) == 201, "\(what)")
                do {
                    let n = try await write(keyed)
                    Issue.record("\(what), sent again, answered \(n) rows")
                } catch let e as FennecError {
                    #expect(e.status == 200 && e.message.hasPrefix(words), "\(what): \(e)")
                    #expect(isNote(String(e.message.dropFirst(words.count))), "\(what): \(e)")
                }
            }
            #expect(try await db.from("docs").where("n", 8).count() == 201)
            // One whose answer was kept is answered as it was.
            for _ in 0..<2 {
                let r = try await db.run("set docs {n: 1} where id = 1 returning n", params: [], idempotencyKey: "small")
                #expect(r.rows.map { $0["n"]?.int } == [1])
            }
        }

        /// A NaN or an infinity is refused before a request is made, where
        /// `null` went in its place.
        @Test func connectSendsNoNumberJSONCannotCarry() async throws {
            let stub = try Stub()
            defer { stub.close() }
            let db = Fennec.connect(url: stub.url)
            let words = { (what: String) in "\(what) is NaN, a number JSON cannot carry -- did you mean 'null'?" }
            await #expect(throws: FennecError.builder(words("value"))) { try await db.run("del docs where x != $1", Double.nan) }
            await #expect(throws: FennecError.builder(words("x"))) { try await db.run("put docs $1", [["x": .double(.nan)]] as Value) }
            await #expect(throws: FennecError.builder(words("value"))) {
                try await db.batch([("put docs {v: $1}", [.floats([1, .nan])])])
            }
            await #expect(throws: FennecError.builder(words("x"))) { try await db.from("docs").where("x", Double.nan).delete() }
            #expect(stub.seen.isEmpty)
        }

        /// A claim held at the server until a job comes (`withWait`): taken
        /// once one is enqueued, ended on time with no row, and given up by
        /// cancelling its task.
        ///
        /// A job is ready by an instant the test holds, not by now(): a lease
        /// of now() + a minute runs out whenever a minute passes between two
        /// claims, and an iOS simulator's run once stalled 75 s between them,
        /// the second claim taking a job the first held. now() writes the
        /// leases still, every one of them past that instant.
        @Test func connectHoldsAClaimUntilAJobComes() async throws {
            let s = try await Server("held")
            defer { s.stop() }
            try await s.run("create collection jobs (kind text, run_at timestamp @sorted, owner text)")
            let db = Fennec.connect(url: s.url)
            // Past every job's run_at (milliseconds since the epoch).
            let ready = 1000
            @Sendable func claim(_ c: FennecRemote, _ owner: String) async throws -> [Row] {
                try await c.from("jobs").where(.raw("run_at <= ?", ready)).order("run_at").limit(1)
                    .updateReturning(["owner": .string(owner), "run_at": .expr("now() + ?", 60000)] as Value, returning: ["kind"])
            }
            let held = Task { try await claim(db.withWait(10), "w1") }
            try await Task.sleep(nanoseconds: 200_000_000)
            try await db.execute(#"put jobs {kind: "mail", run_at: 1}"#)
            #expect(try await held.value.compactMap { $0["kind"]?.string } == ["mail"])
            #expect(try await claim(db.withWait(0.3), "w2").isEmpty)
            let given = Task { try await claim(db.withWait(10), "w3") }
            try await Task.sleep(nanoseconds: 100_000_000)
            given.cancel()
            do {
                _ = try await given.value
                Issue.record("a cancelled claim was answered")
            } catch {}
        }

        /// `/query` answers `{"rows", "facets"}` when facets were asked, and
        /// the bare array otherwise; a mark is a column of the rows either way.
        @Test func connectReadsFacetsAndMarks() async throws {
            let s = try await Server("facets")
            defer { s.stop() }
            try await s.run("create collection docs (kind text, body text @text)")
            try await s.run(#"put docs [{kind: "a", body: "rust is fast"}, {kind: "a", body: "rust"}, {kind: "b", body: "go"}]"#)
            let db = Fennec.connect(url: s.url)
            let got = try await db.from("docs").highlight("body").match("body", "rust").facet("kind").answer()
            #expect(got.rows.count == 2)
            #expect(got.rows.allSatisfy { $0["highlight(body)"] == [[0, 4]] })
            #expect(got.facets["kind"] == [FacetCount(value: "a", count: 2)])
            let all = try await db.from("docs").facet("kind").limit(1).answer()
            #expect(all.rows.count == 1)
            #expect(all.facets["kind"] == [FacetCount(value: "a", count: 2), FacetCount(value: "b", count: 1)])
            #expect(try await db.from("docs").answer().facets.isEmpty)
        }
    }

    /// A value the tests' tasks share.
    final class Box<T: Sendable>: @unchecked Sendable {
        private var value: T
        private let lock = NSLockish()
        init(_ v: T) { value = v }
        func get() -> T { lock.with { value } }
        func set(_ f: (T) -> T) { lock.with { value = f(value) } }
    }
#endif
