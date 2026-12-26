import Foundation
import Testing

@testable import FennecDB

struct Unsigned: Codable, FennecValue {
    var hash: UInt64
    var n: UInt
    var hashes: [UInt64]
}

/// An integer goes out as every digit of it and comes back as the type
/// that holds it; one past a 64-bit int is refused, never rounded.
@Suite struct Numbers {
    /// A `UInt64` or a `UInt` past `Int64.max` is an `EncodingError` the
    /// caller catches, where `Int64(_:)` trapped; up to it, the int it is.
    @Test func anUnsignedPastInt64IsRefusedNotTrapped() throws {
        let top = UInt64(Int64.max)
        let v = try Unsigned(hash: top, n: UInt(top), hashes: [top]).fennecValue()
        #expect(v == ["hash": .int(Int64.max), "n": .int(Int64.max), "hashes": [.int(Int64.max)]])
        #expect(v.json == #"{"hash":9223372036854775807,"n":9223372036854775807,"hashes":[9223372036854775807]}"#)
        for past in [
            Unsigned(hash: top + 1, n: 0, hashes: []), Unsigned(hash: 0, n: .max, hashes: []),
            Unsigned(hash: 0, n: 0, hashes: [1, .max]),
        ] {
            #expect(throws: EncodingError.self) { try past.fennecValue() }
        }
        do {
            _ = try Unsigned(hash: .max, n: 0, hashes: []).fennecValue()
            Issue.record("UInt64.max was encoded")
        } catch EncodingError.invalidValue(_, let context) {
            #expect(context.codingPath.map(\.stringValue) == ["hash"])
            #expect(context.debugDescription == "18446744073709551615 is past a 64-bit int, the widest integer fennecdb holds")
        }
    }

    /// JSON has no word for a NaN or an infinity, and each went as `null`:
    /// over the value it was stored on, and in a filter as the rows whose
    /// field is null. Refused by its field before anything is run.
    @Test func aNaNOrAnInfinityIsRefusedWhereANullWasSent() async throws {
        let db = try Fennec.memory()
        try await db.execute("create collection docs (x float, xs [float], v vector<2>, meta json)")
        try await db.execute("put docs [{id: 1, x: 3, xs: [1], v: [1, 2], meta: {a: 1}}, {id: 2}]")
        let kept = try await db.query("get docs")
        let docs = try db.from("docs")
        for (n, shown) in [(Double.nan, "NaN"), (.infinity, "Infinity"), (-.infinity, "-Infinity")] {
            let v = Value.double(n)
            let made: [(String, () throws -> Any)] = [
                ("x", { try docs.where("id", 1).toUpdate(["x": v] as Value) }),
                ("x", { try docs.toInsert(["x": v] as Value) }),
                ("x", { try docs.toUpsert(["id": 1] as Value, ["x": .expr("x + ?", v)] as Value) }),
                ("xs", { try docs.toInsert(["xs": [1, v]] as Value) }),
                ("v", { try docs.toInsert(["v": .floats([1, Float(n)])] as Value) }),
                ("meta", { try docs.toInsert(["meta": ["a": ["b": v]]] as Value) }),
                ("x", { try docs.where("x", n).toDelete() }),
                ("x", { try docs.where("x", "!=", n).toDelete() }),
                ("x", { try docs.where(["x": ["in": [v, 3]]]).toDelete() }),
                ("x", { try docs.where(["x": .param(v)]).toDelete() }),
                ("raw", { try docs.where(.raw("x > ?", n)).toFennecQL() }),
                ("v", { try docs.near("v", [Float(n), 0]).toFennecQL() }),
                ("argument", { try Call.call("stamp", ["x": v] as Value).toCall() }),
                ("claim", { try Call.call("stamp", claims: ["x": v] as Value).toCall() }),
            ]
            for (what, make) in made { #expect(said(make) == words(what, shown), "\(what)") }
            // A text's parameters, by the name of the member holding it.
            for (what, text, param) in [
                ("value", "set docs {x: $1} where id = 1", v), ("value", "del docs where x != $1", v),
                ("value", "set docs {xs: $1} where id = 1", [1, v]), ("value", "set docs {v: $1} where id = 1", .floats([1, Float(n)])),
                ("x", "put docs $1", [["id": 1, "x": v]]), ("a", "set docs {meta: $1} where id = 1", ["a": v]),
            ] as [(String, String, Value)] {
                await #expect(throws: FennecError.builder(words(what, shown)), "\(text)") { try await db.run(text, param) }
            }
            // A replica of the rows whose field is null.
            await #expect(throws: FennecError.builder(words("x", shown))) {
                try await Fennec.sync(url: "http://127.0.0.1:9", shapes: [Shape("docs", where: ["x": v])], path: try scratch("nan"))
            }
        }
        #expect(try await db.query("get docs") == kept)
        // The nearest that stays taken.
        #expect(try await docs.where("id", 1).update(["x": 1e300, "xs": [-0.0], "meta": nil] as Value) == 1)
        #expect(try await docs.where("x", nil as Value).count() == 1)
        try await db.close()
    }

    @Test func aNaNIsFoundWhereverItStandsInAVector() throws {
        let docs = try Query.from("docs")
        for at in 0..<9 {
            var v = [Float](repeating: .greatestFiniteMagnitude, count: 9)
            #expect(try docs.near("v", v).toFennecQL().params == [.floats(v)])
            for (n, shown) in [(Float.nan, "NaN"), (-Float.nan, "NaN"), (-.infinity, "-Infinity")] {
                v[at] = n
                #expect(said { try docs.near("v", v).toFennecQL() } == words("v", shown), "\(shown) at \(at)")
                let wide = Value.array(v.map { .double(Double($0)) })
                #expect(said { try docs.near("v", wide).toFennecQL() } == words("v", shown), "\(shown) at \(at)")
            }
        }
    }

    private func words(_ what: String, _ n: String) -> String {
        "\(what) is \(n), a number JSON cannot carry -- did you mean 'null'?"
    }

    /// What a step's refusal said; nil where it was taken.
    private func said(_ make: () throws -> Any) -> String? {
        do {
            _ = try make()
            return nil
        } catch {
            return (error as? FennecError)?.message ?? "\(error)"
        }
    }

    /// `int` answers `nil` where an `Int` does not hold the number.
    @Test func aWholeNumberReadsAsTheTypeThatHoldsIt() throws {
        let read = try Value.parse(#"{"t":3000000000,"f":10000000000000000000,"m":-9223372036854775808}"#)
        #expect(read["t"]?.int == 3_000_000_000)
        #expect(read["f"] == .double(1e19))
        #expect(read["f"]?.int == nil)
        #expect(read["m"]?.int == Int.min)
        #expect(Value.double(-9.223372036854775808e18).int == Int.min)
        #expect(Value.double(9.223372036854775808e18).int == nil)
        #expect(Value.double(.infinity).int == nil)
        #expect(Value.double(0.5).int == nil)
    }

    /// A `UInt64` past 2^53 reaches the engine as every digit, and finds its row.
    @Test func anIntegerPast2To53FindsItsRow() async throws {
        let db = try Fennec.memory()
        try await db.execute("create collection t (hash int, n int, hashes [int])")
        let n = (UInt64(1) << 60) + 1
        try await db.execute("put t $1", Unsigned(hash: n, n: UInt(n), hashes: [n]))
        let rows = try await db.query("get t select hash, n, hashes where hash = $1", Int64(n))
        #expect(rows.count == 1)
        #expect(rows.first?["hash"] == .int(Int64(n)))
        #expect(rows.first?["hashes"] == [.int(Int64(n))])
        await #expect(throws: EncodingError.self) { try await db.execute("put t $1", Unsigned(hash: .max, n: 0, hashes: [])) }
        #expect(try await db.query("get t").count == 1)
        try await db.close()
    }
}
