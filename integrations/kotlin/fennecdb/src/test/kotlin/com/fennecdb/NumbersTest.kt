package com.fennecdb

import kotlinx.coroutines.runBlocking
import java.math.BigDecimal
import java.math.BigInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.DoubleAdder
import java.util.concurrent.atomic.LongAccumulator
import java.util.concurrent.atomic.LongAdder
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull

/**
 * An integer goes out as every digit of it and comes back as the type that
 * holds it; one past a 64-bit int is refused, never rounded, and a getter
 * answers `null` where its type does not hold the number.
 */
class NumbersTest {
    private val twoTo60Plus1 = (1L shl 60) + 1

    /** `long()` and `int()` answer `null` past their type, where `toLong()` saturated and `toInt()` wrapped. */
    @Test
    fun aWholeNumberReadsAsTheTypeThatHoldsIt() {
        val twoTo63 = -Long.MIN_VALUE.toDouble()
        val row = Row(
            linkedMapOf(
                "huge" to 1e19, "twoTo63" to twoTo63, "least" to Long.MIN_VALUE.toDouble(),
                "below" to Math.nextDown(twoTo63), "inf" to Double.POSITIVE_INFINITY, "nan" to Double.NaN,
                "half" to 0.5, "intMax" to Int.MAX_VALUE.toLong(), "intMin" to Int.MIN_VALUE.toLong(),
                "pastInt" to Int.MAX_VALUE + 1L, "underInt" to Int.MIN_VALUE - 1L, "seconds" to 3_000_000_000L,
                "whole" to 2147483647.0,
            ),
        )
        assertNull(row.long("huge"))
        assertNull(row.long("twoTo63"))
        assertEquals(Long.MIN_VALUE, row.long("least"))
        assertEquals(9223372036854774784L, row.long("below"))
        assertNull(row.long("inf"))
        assertNull(row.long("nan"))
        assertNull(row.long("half"))
        assertEquals(Int.MAX_VALUE, row.int("intMax"))
        assertEquals(Int.MIN_VALUE, row.int("intMin"))
        assertNull(row.int("pastInt"))
        assertNull(row.int("underInt"))
        // A time in seconds past 2038, which `toInt()` read as -1294967296.
        assertNull(row.int("seconds"))
        assertEquals(3_000_000_000L, row.long("seconds"))
        assertEquals(Int.MAX_VALUE, row.int("whole"))
        assertNull(row.int("huge"))

        // As the engine answers them: a float of 2^63 and more is written
        // with every digit, past a Long, so it reads as a Double.
        val read = Json.parse("""{"t":3000000000,"f":10000000000000000000,"m":-9223372036854775808}""") as Row
        assertEquals(3_000_000_000L, read.long("t"))
        assertNull(read.int("t"))
        assertEquals(1e19, read["f"])
        assertNull(read.long("f"))
        assertEquals(Long.MIN_VALUE, read.long("m"))
    }

    /** A BigInteger, a whole BigDecimal and an AtomicLong go as every digit, where `toDouble()` lost them past 2^53. */
    @Test
    fun anIntegerGoesAsEveryDigitOrIsRefused() {
        assertEquals("1152921504606846977", Json.write(BigInteger.valueOf(twoTo60Plus1)))
        assertEquals("9223372036854775807", Json.write(BigInteger.valueOf(Long.MAX_VALUE)))
        assertEquals("-9223372036854775808", Json.write(BigInteger.ONE.shiftLeft(63).negate()))
        assertEquals("1152921504606846977", Json.write(AtomicLong(twoTo60Plus1)))
        assertEquals("1152921504606846977", Json.write(BigDecimal("1152921504606846977")))
        assertEquals("1152921504606846977", Json.write(BigDecimal("1152921504606846977.000")))
        assertEquals("1000000000000000000", Json.write(BigDecimal("1E+18")))
        assertEquals("0", Json.write(BigDecimal("0E+5")))
        assertEquals("0", Json.write(BigDecimal("0.000")))
        assertEquals("5", Json.write(BigDecimal("5.0")))
        // A fraction is the Double nearest it, as the server reads its digits.
        assertEquals("0.1", Json.write(BigDecimal("0.1")))
        assertEquals("-2.5", Json.write(BigDecimal("-2.5")))
        assertEquals("""{"id":1152921504606846977,"ids":[1152921504606846977]}""",
            Json.write(linkedMapOf("id" to BigInteger.valueOf(twoTo60Plus1), "ids" to listOf(BigDecimal(twoTo60Plus1)))))

        for (past in listOf(
            BigInteger.ONE.shiftLeft(63), BigInteger.ONE.shiftLeft(63).negate().subtract(BigInteger.ONE),
            BigInteger("18446744073709551615"), BigDecimal("1E+19"), BigDecimal("9.3E+18"),
            // Refused by its count of digits, none of the billion made.
            BigDecimal("1E+999999999"),
        )) {
            val e = assertFailsWith<FennecException>(past.toString()) { Json.write(listOf(past)) }
            assertEquals(FennecException.Code.BUILDER, e.code)
            assertEquals("$past is past a 64-bit int, the widest integer fennecdb holds", e.message)
        }
    }

    /**
     * A `Number` of a kind `Json` does not name goes by its own text past
     * 1e15: an integer's digits as every digit or refused, any other text as
     * the `Double` nearest it -- never an integer rounded through
     * `toDouble()`, nor one past a double's range sent as `null`.
     */
    @Test
    fun aNumberOfAnyKindGoesAsEveryDigitOrIsRefused() {
        val adder = LongAdder().apply { add(twoTo60Plus1) }
        assertEquals("1152921504606846977", Json.write(adder))
        val acc = LongAccumulator(Long::plus, 0).apply { accumulate(twoTo60Plus1) }
        assertEquals("1152921504606846977", Json.write(acc))
        assertEquals("1152921504606846977", Json.write(Unsigned(twoTo60Plus1)))
        assertEquals("-1152921504606846977", Json.write(Other("-1152921504606846977")))
        assertEquals("1152921504606846977", Json.write(Other("0001152921504606846977")))
        assertEquals("5", Json.write(Unsigned(5)))
        assertEquals("1000000000000000", Json.write(Unsigned(1_000_000_000_000_000)))
        // A double's text is a float's: as before, never an int, never refused.
        assertEquals("1.0E19", Json.write(DoubleAdder().apply { add(1e19) }))
        assertEquals("1.15292150460684698E18", Json.write(DoubleAdder().apply { add(twoTo60Plus1.toDouble()) }))
        assertEquals("0.5", Json.write(DoubleAdder().apply { add(0.5) }))
        // A fraction, a ratio: the Double nearest it.
        assertEquals("1.15292150460684698E18", Json.write(Other("1152921504606846976.5")))
        assertEquals((1e20 / 3).toString(), Json.write(Other("100000000000000000000/3", 1e20 / 3)))

        for (past in listOf<Number>(
            // Guava's UnsignedLong.fromLongBits(-1), which went as 1.8446744073709552E19.
            Unsigned(-1), Unsigned(Long.MIN_VALUE),
            // Past a double's range: it went as null.
            Other("1" + "0".repeat(400)),
        )) {
            val e = assertFailsWith<FennecException>(past.toString()) { Json.write(mapOf("n" to past)) }
            assertEquals(FennecException.Code.BUILDER, e.code)
            assertEquals("$past is past a 64-bit int, the widest integer fennecdb holds", e.message)
        }
    }

    /**
     * JSON has no word for a NaN or an infinity, and each went as `null`:
     * over the value it was stored on, and in a filter as the rows whose
     * field is null. Refused by its field before anything is run.
     */
    @Test
    fun aNaNOrAnInfinityIsRefusedWhereANullWasSent() = runBlocking {
        val db = Fennec.memory()
        db.execute("create collection docs (x float, xs [float], v vector<2>, meta json)")
        db.execute("put docs [{id: 1, x: 3, xs: [1], v: [1, 2], meta: {a: 1}}, {id: 2}]")
        val kept = db.query("get docs")
        val docs = db.from("docs")
        val far = BigDecimal("1" + "0".repeat(400) + ".5")
        for (n in listOf(Double.NaN, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY)) {
            suspend fun refused(what: String, text: String = what, step: suspend () -> Any?) {
                val e = assertFailsWith<FennecException>(text) { step() }
                assertEquals(FennecException.Code.BUILDER, e.code)
                assertEquals("$what is $n, a number JSON cannot carry -- did you mean 'null'?", e.message, text)
            }
            refused("x") { docs.where("id", 1).toUpdate(mapOf("x" to n)) }
            refused("x") { docs.toInsert(mapOf("x" to n.toFloat())) }
            refused("x") { docs.toUpsert(mapOf("id" to 1), mapOf("x" to Computed.expr("x + ?", n))) }
            refused("xs") { docs.toInsert(mapOf("xs" to listOf(1, n))) }
            refused("xs") { docs.toInsert(mapOf("xs" to doubleArrayOf(1.0, n))) }
            refused("v") { docs.toInsert(mapOf("v" to floatArrayOf(1f, n.toFloat()))) }
            refused("meta") { docs.toInsert(mapOf("meta" to mapOf("a" to mapOf("b" to n)))) }
            refused("x") { docs.where("x", n).toDelete() }
            refused("x") { docs.where("x", "!=", n).toDelete() }
            refused("x") { docs.where(mapOf("x" to mapOf("in" to listOf(n, 3)))).toDelete() }
            refused("x") { docs.where(mapOf("x" to param(n))).toDelete() }
            refused("raw") { docs.where(Cond.raw("x > ?", n)).toFennecQL() }
            refused("v") { docs.near("v", floatArrayOf(n.toFloat(), 0f)).toFennecQL() }
            refused("argument") { call("stamp", mapOf("x" to n)) }
            // A text's parameters, by the name of the member holding it.
            for ((what, text, value) in listOf(
                Triple("value", "set docs {x: \$1} where id = 1", n), Triple("value", "del docs where x != \$1", n),
                Triple("value", "set docs {xs: \$1} where id = 1", listOf(1, n)),
                Triple("value", "set docs {v: \$1} where id = 1", floatArrayOf(1f, n.toFloat())),
                Triple("x", "put docs \$1", listOf(mapOf("id" to 1, "x" to n))),
                Triple("a", "set docs {meta: \$1} where id = 1", mapOf("a" to n)),
            )) refused(what, text) { db.runList(text, listOf(value)) }
            // A replica of the rows whose field is null.
            refused("x") { Shape("docs", where = mapOf("x" to n)).json() }
            assertEquals("inc() takes a number: $n", assertFailsWith<FennecException> { Computed.inc(n) }.message)
        }
        // One of a kind whose digits are a Double's, past its range.
        for (past in listOf<Number>(far, DoubleAdder().apply { add(Double.POSITIVE_INFINITY) })) {
            val e = assertFailsWith<FennecException> { db.runList("set docs {x: \$1} where id = 1", listOf(past)) }
            assertEquals("value is Infinity, a number JSON cannot carry -- did you mean 'null'?", e.message)
        }
        assertEquals(kept, db.query("get docs"))
        // The nearest that stays taken.
        assertEquals(1, docs.where("id", 1).update(mapOf("x" to 1e300, "xs" to listOf(-0.0), "meta" to null)))
        assertEquals(1, docs.where("x", null).count())
        db.close()
    }

    @Test
    fun aNaNIsFoundWhereverItStandsInAVector() {
        val docs = Query.from("docs")
        for (at in 0 until 9) {
            val v = FloatArray(9) { if (it % 2 == 0) Float.MAX_VALUE else -Float.MAX_VALUE }
            assertContentEquals(v, docs.near("v", v).toFennecQL().params.single() as FloatArray)
            for (n in listOf(Float.NaN, Float.POSITIVE_INFINITY, Float.NEGATIVE_INFINITY)) {
                v[at] = n
                for (given in listOf(v, DoubleArray(9) { v[it].toDouble() }, v.map { it.toDouble() }, v.toList())) {
                    val e = assertFailsWith<FennecException> { docs.near("v", given).toFennecQL() }
                    assertEquals("v is ${n.toDouble()}, a number JSON cannot carry -- did you mean 'null'?", e.message, "$n at $at")
                }
            }
        }
    }

    /** A refusal that names a value names an integer past 64 bits too, by its text, and says what was wrong with the call. */
    @Test
    fun aRefusalNamesAnIntegerPast64Bits() {
        val big = BigInteger.ONE.shiftLeft(64)
        assertEquals(
            "match takes its words as text: 18446744073709551616",
            assertFailsWith<FennecException> { Query.from("t").matchOf("title", big, null, null) }.message,
        )
        assertEquals("a tag must be text: 18446744073709551616", assertFailsWith<FennecException> { Builder.text(big, "a tag") }.message)
        assertEquals(
            "expected an object as a condition: 18446744073709551616",
            assertFailsWith<FennecException> { Builder.toNode(big) }.message,
        )
        // A value Json.write takes is named as it writes it, as before.
        assertEquals("a tag must be text: [1,\"a\"]", assertFailsWith<FennecException> { Builder.text(listOf(1L, "a"), "a tag") }.message)
    }

    /** The digits reach the engine as the int they are: a row is found by the Long it holds and read back whole. */
    @Test
    fun anIntegerPast2To53FindsItsRow() = runBlocking {
        val db = Fennec.memory()
        db.execute("create collection t (n int, j json)")
        db.execute("put t {n: \$1, j: \$2}", BigInteger.valueOf(twoTo60Plus1), listOf(BigDecimal(twoTo60Plus1)))
        val rows = db.query("get t select n, j where n = \$1", twoTo60Plus1)
        assertEquals(1, rows.size)
        assertEquals(twoTo60Plus1, rows[0].long("n"))
        assertEquals(listOf(twoTo60Plus1), rows[0].list("j"))
        // Refused by the binding before anything is sent: the engine's int
        // field refuses the float 2^63 went as before, with QUERY.
        for (past in listOf<Number>(BigInteger.ONE.shiftLeft(63), Unsigned(-1))) {
            val e = assertFailsWith<FennecException> { db.execute("put t {n: \$1}", past) }
            assertEquals(FennecException.Code.BUILDER, e.code)
        }
        assertEquals(1, db.query("get t").size)
        // A LongAdder of 2^60 + 1 went as 1.15292150460684698E18, which an
        // int field stored as 2^60.
        db.execute("create collection u (n int)")
        db.execute("put u {n: \$1}", LongAdder().apply { add(twoTo60Plus1) })
        assertEquals(twoTo60Plus1, db.query("get u select n where n = \$1", twoTo60Plus1).single().long("n"))
        db.close()
    }
}

/**
 * A `Number` of a kind `Json` names nowhere, as Guava's `UnsignedLong` is:
 * its text the unsigned digits, its `Double` rounded, its `Long` the bits.
 */
private class Unsigned(private val bits: Long) : Number() {
    override fun toByte() = bits.toByte()
    override fun toShort() = bits.toShort()
    override fun toInt() = bits.toInt()
    override fun toLong() = bits
    override fun toFloat() = toDouble().toFloat()
    override fun toDouble() = java.lang.Long.toUnsignedString(bits).toDouble()
    override fun toString(): String = java.lang.Long.toUnsignedString(bits)
}

/** A `Number` whose text is given, its `Double` read from it unless given too. */
private class Other(private val text: String, private val d: Double = text.toDouble()) : Number() {
    override fun toByte() = d.toInt().toByte()
    override fun toShort() = d.toInt().toShort()
    override fun toInt() = d.toInt()
    override fun toLong() = d.toLong()
    override fun toFloat() = d.toFloat()
    override fun toDouble() = d
    override fun toString() = text
}
