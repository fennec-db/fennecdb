package com.fennecdb

import kotlinx.coroutines.runBlocking
import java.math.BigDecimal
import java.math.BigInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.test.Test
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
        assertFailsWith<FennecException> { db.execute("put t {n: \$1}", BigInteger.ONE.shiftLeft(63)) }
        assertEquals(1, db.query("get t").size)
        db.close()
    }
}
