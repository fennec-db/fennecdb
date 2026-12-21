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
