// A token as a connection's and a replica's requests carry it: without the
// white space around it, as a file read whole ends in a line break, and
// refused, never shown, where no request carries it. URLSession sent such a
// request with no token at all and said nothing, so a good one was a 401
// told as "none". Against a scripted server (Stub.swift) and a real one
// (Servers.swift); macOS alone, as they are.
#if os(macOS)
    import Testing

    @testable import FennecDB

    private let control = "the token holds a line break or another control character, which no request can send"
    private let letter = "the token holds a letter outside ASCII, which URLSession cannot send"

    /// What `body` threw, nil where it threw nothing.
    private func refused(_ body: () async throws -> some Any) async -> FennecError? {
        do {
            _ = try await body()
            return nil
        } catch {
            return error as? FennecError
        }
    }

    private func shows(_ said: Any) -> Bool {
        let text = String(reflecting: said)
        return text.contains("s3c") || text.contains("r3t")
    }

    @Suite struct Tokens {
        @Test func theWhiteSpaceAroundATokenIsNoneOfIt() async throws {
            let s = try Stub()
            defer { s.close() }
            let plain = "Bearer s3cr3t"
            let carried: [(String?, String?)] = [
                ("s3cr3t", plain), ("s3cr3t\n", plain), ("s3cr3t\r\n", plain), (" \t\u{c} s3cr3t \n\n", plain),
                // White space inside is the token's own.
                ("two\twords here", "Bearer two\twords here"),
                // None, as an empty one is none.
                ("\n", nil), (" \r\n", nil), ("", nil), (nil, nil),
            ]
            for (token, want) in carried {
                let before = s.seen.count
                let db = Fennec.connect(url: s.url, token: token)
                _ = try await db.query("get t")
                _ = try await db.withIdempotencyKey("k").batch([("put t {n: 1}", [])])
                db.setToken("another")
                db.setToken(token)
                _ = try await db.from("t").rows()
                #expect(s.seen[before...].map { $0.head["authorization"] } == [want, want, want], "\(token ?? "nil")")
            }
        }

        /// `connect` and `setToken` do not throw, so each request does,
        /// nothing sent; a token given again goes on.
        @Test func aTokenNoRequestCarriesIsRefusedAndNeverShown() async throws {
            let s = try Stub()
            defer { s.close() }
            for (token, words) in [
                ("s3cr3t\nof two lines", control), ("s3c\rr3t", control), ("s3c\u{0}r3t", control), ("s3c\u{1b}r3t", control),
                ("s3cr3t\u{7f}", control), ("s3cr3t-é", letter), ("s3cr3t-ş", letter), ("s3cr3t\u{a0}", letter),
            ] {
                let set = Fennec.connect(url: s.url, token: "held")
                set.setToken(token)
                for db in [Fennec.connect(url: s.url, token: token), set] {
                    for e in [
                        await refused { try await db.query("get t") }, await refused { try await db.from("t").rows() },
                        await refused { try await db.withIdempotencyKey("k").batch([("put t {n: 1}", [])]) },
                    ] {
                        #expect(e?.message == words && e?.code == .misuse && e?.status == nil)
                        #expect(!shows(e as Any))
                    }
                    #expect(!shows(await refused { try await Fennec.sync(url: s.url, token: token, shapes: [open], path: try scratch("token-start")) } as Any))
                }
                #expect(s.seen.isEmpty)
                set.setToken("s3cr3t\n")
            }
            let db = Fennec.connect(url: s.url, token: "s3c\nr3t")
            db.setToken("s3cr3t")
            _ = try await db.query("get t")
            #expect(s.seen.map { $0.head["authorization"] } == ["Bearer s3cr3t"])
        }

        @Test func aReplicaReadsEachTokenItIsHandedSo() async throws {
            let s = try await Server("token-space", token: "s3cr3t")
            defer { s.stop() }
            let refusal = await refused {
                try await Fennec.sync(url: s.url, token: "s3c\nr3t", shapes: [open], path: try scratch("sync-token-bad"))
            }
            #expect(refusal?.message == control && refusal?.code == .misuse)

            let given = try await Fennec.sync(url: s.url, token: "s3cr3t\r\n", shapes: [open], path: try scratch("sync-token-space"))
            await given.replica!.ready()
            #expect(try await given.replica!.remote.query("get tasks").count == 3)
            // The app's own: not taken, the one held going on, and the
            // status says why until a token is taken.
            given.replica!.setToken("s3c\nr3t")
            let said = await given.replica!.refresh()
            #expect(said.error?.message == control && said.token == nil && !shows(said))
            try await given.from("tasks").insert(["title": "under the one held", "status": "open"] as Value)
            await given.replica!.pushed()
            #expect(try await s.run(#"get tasks where title = "under the one held""#).rows.count == 1)
            given.replica!.setToken("s3cr3t\n")
            #expect(await given.replica!.refresh().error == nil)
            try await given.close()

            // The provider's: one no request carries is an ask that failed,
            // told as one, and so is white space alone; asked again, the one
            // read whole from a file goes on.
            let hands = Box(["s3c\nr3t", " \n", "\ts3cr3t\n"])
            let db = try await Fennec.sync(
                url: s.url, shapes: [open], path: try scratch("sync-token-provided"),
                tokenProvider: { _ in
                    let next = hands.get()[0]
                    hands.set { Array($0.dropFirst()) }
                    return next
                })
            for (left, why) in [(2, control), (1, "it handed over no token")] {
                try await eventually("the ask that failed") {
                    let st = await db.replica!.refresh()
                    return hands.get().count == left && st.token?.stage == .failed
                }
                let st = db.replica!.status
                #expect(st.error?.message == "the token provider failed: \(why)" && !shows(st))
                db.replica!.resume()
            }
            await db.replica!.ready()
            #expect(await db.replica!.refresh().error == nil)
            // Handed over by the app while one is wanted: the ask failed.
            try await db.close()
            let bare = try await Fennec.sync(url: s.url, shapes: [open], path: try scratch("sync-token-bare"))
            try await eventually("a token asked of the app") { await bare.replica!.refresh().token?.stage == .asked }
            bare.replica!.setToken("s3c\nr3t")
            let st = await bare.replica!.refresh()
            #expect(st.error?.message == control && st.token?.stage == .failed && !shows(st))
            bare.replica!.setToken(" s3cr3t\n")
            await bare.replica!.ready()
            #expect(await bare.replica!.refresh().error == nil)
            try await bare.close()
        }
    }
#endif
