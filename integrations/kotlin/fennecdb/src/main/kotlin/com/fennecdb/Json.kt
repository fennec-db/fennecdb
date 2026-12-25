package com.fennecdb

import java.math.BigDecimal
import java.math.BigInteger
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.LongAccumulator
import java.util.concurrent.atomic.LongAdder

/**
 * A row of an answer, a document, an object of a json field: its fields in
 * order (a [LinkedHashMap] under it), each found by name, with getters
 * that say what they expect.
 *
 * A number written without a fraction or an exponent is a [Long], the rest
 * [Double]s -- and so is a whole one past a Long, which the engine writes a
 * float of 2^63 and more as; a list is a [List], an object a [Row].
 */
class Row(private val fields: Map<String, Any?>) : Map<String, Any?> by fields {
    fun string(key: String): String? = fields[key] as? String

    /**
     * A whole number a [Long] holds: an int, or a whole `Double` from -2^63
     * up to 2^63 (which `toLong()` would have saturated to
     * `Long.MAX_VALUE`); `null` for a fraction or a number past that.
     */
    fun long(key: String): Long? = when (val v = fields[key]) {
        is Long -> v
        // -2^63 is a Long's least, and 2^63, its negation, the first whole
        // Double past its greatest.
        is Double -> if (v == Math.floor(v) && v >= Long.MIN_VALUE.toDouble() && v < -Long.MIN_VALUE.toDouble()) v.toLong() else null
        else -> null
    }

    /** A whole number an [Int] holds; `null` past it, where `toInt()` would wrap (3 000 000 000 as -1 294 967 296). */
    fun int(key: String): Int? = long(key)?.takeIf { it >= Int.MIN_VALUE && it <= Int.MAX_VALUE }?.toInt()

    /** Any number, as the `Double` nearest it. */
    fun double(key: String): Double? = (fields[key] as? Number)?.toDouble()

    fun bool(key: String): Boolean? = fields[key] as? Boolean

    fun row(key: String): Row? = fields[key] as? Row

    fun list(key: String): List<Any?>? = fields[key] as? List<*>

    /** A list of numbers as a vector: each the `Float` the engine stored. */
    fun floats(key: String): FloatArray? {
        val list = list(key) ?: return null
        return FloatArray(list.size) { (list[it] as? Number)?.toFloat() ?: return null }
    }

    override fun equals(other: Any?): Boolean = other is Map<*, *> && fields == other

    override fun hashCode(): Int = fields.hashCode()

    override fun toString(): String = Json.write(this)
}

/**
 * JSON both ways: the library's answers read, parameters written. A reader
 * of its own rather than a library's -- org.json is Android's alone, and
 * Moshi or kotlinx.serialization would be a dependency of every app for a
 * page of code.
 */
internal object Json {
    fun parse(text: String): Any? {
        val r = Reader(text)
        r.space()
        val v = r.value(0)
        r.space()
        if (r.at != text.length) throw r.fail("trailing characters")
        return v
    }

    private class Reader(val s: String) {
        var at = 0

        fun fail(why: String) = FennecException(FennecException.Code.QUERY, "the library answered JSON the binding cannot read: $why at $at")

        fun space() {
            while (at < s.length && (s[at] == ' ' || s[at] == '\n' || s[at] == '\r' || s[at] == '\t')) at++
        }

        fun literal(word: String, v: Any?): Any? {
            if (!s.startsWith(word, at)) throw fail("a bad literal")
            at += word.length
            return v
        }

        fun value(depth: Int): Any? {
            if (depth > 512) throw fail("nesting too deep")
            if (at >= s.length) throw fail("the end")
            return when (s[at]) {
                'n' -> literal("null", null)
                't' -> literal("true", true)
                'f' -> literal("false", false)
                '"' -> string()
                '[' -> {
                    at++
                    val items = ArrayList<Any?>()
                    space()
                    if (at < s.length && s[at] == ']') {
                        at++
                        return items
                    }
                    while (true) {
                        space()
                        items.add(value(depth + 1))
                        space()
                        if (at >= s.length) throw fail("an unclosed list")
                        when (s[at++]) {
                            ',' -> continue
                            ']' -> return items
                            else -> throw fail("a list")
                        }
                    }
                    @Suppress("UNREACHABLE_CODE")
                    items
                }
                '{' -> {
                    at++
                    val fields = LinkedHashMap<String, Any?>()
                    space()
                    if (at < s.length && s[at] == '}') {
                        at++
                        return Row(fields)
                    }
                    while (true) {
                        space()
                        if (at >= s.length || s[at] != '"') throw fail("a key")
                        val key = string()
                        space()
                        if (at >= s.length || s[at] != ':') throw fail("a colon")
                        at++
                        space()
                        fields[key] = value(depth + 1)
                        space()
                        if (at >= s.length) throw fail("an unclosed object")
                        when (s[at++]) {
                            ',' -> continue
                            '}' -> return Row(fields)
                            else -> throw fail("an object")
                        }
                    }
                    @Suppress("UNREACHABLE_CODE")
                    null
                }
                else -> number()
            }
        }

        fun number(): Any {
            val start = at
            var whole = true
            while (at < s.length && s[at] in "0123456789+-.eE") {
                if (s[at] == '.' || s[at] == 'e' || s[at] == 'E') whole = false
                at++
            }
            val text = s.substring(start, at)
            if (text.isEmpty()) throw fail("a value")
            if (whole) text.toLongOrNull()?.let { return it }
            return text.toDoubleOrNull() ?: throw fail("a number")
        }

        fun string(): String {
            at++
            val out = StringBuilder()
            while (true) {
                if (at >= s.length) throw fail("an unclosed string")
                val c = s[at++]
                when (c) {
                    '"' -> return out.toString()
                    '\\' -> {
                        if (at >= s.length) throw fail("an escape")
                        when (val e = s[at++]) {
                            'n' -> out.append('\n')
                            't' -> out.append('\t')
                            'r' -> out.append('\r')
                            'b' -> out.append('\b')
                            'f' -> out.append('\u000c')
                            'u' -> {
                                if (at + 4 > s.length) throw fail("an escape")
                                out.append(s.substring(at, at + 4).toInt(16).toChar())
                                at += 4
                            }
                            else -> out.append(e)
                        }
                    }
                    else -> out.append(c)
                }
            }
        }
    }

    // ------------------------------------------------------------- writing

    fun write(v: Any?): String = StringBuilder().also { write(v, it) }.toString()

    fun write(v: Any?, out: StringBuilder) {
        when (v) {
            null -> out.append("null")
            is String -> quote(v, out)
            is Boolean -> out.append(v)
            is Long, is Int, is Short, is Byte -> out.append(v.toString())
            is Float -> out.append(number(v))
            is Double -> out.append(number(v))
            // Inside `Number`'s branch: the kinds above, a list and a map
            // test no more types than they did.
            is Number -> out.append(
                when (v) {
                    is BigInteger -> integer(v)
                    is BigDecimal -> decimal(v)
                    is AtomicLong, is AtomicInteger, is LongAdder, is LongAccumulator -> v.toString()
                    else -> other(v)
                },
            )
            is FloatArray -> list(v.size, out) { out.append(number(v[it])) }
            is DoubleArray -> list(v.size, out) { out.append(number(v[it])) }
            is IntArray -> list(v.size, out) { out.append(v[it]) }
            is LongArray -> list(v.size, out) { out.append(v[it]) }
            is List<*> -> list(v.size, out) { write(v[it], out) }
            is Array<*> -> list(v.size, out) { write(v[it], out) }
            is Map<*, *> -> {
                out.append('{')
                var first = true
                for ((k, x) in v) {
                    if (!first) out.append(',')
                    first = false
                    quote(k.toString(), out)
                    out.append(':')
                    write(x, out)
                }
                out.append('}')
            }
            else -> throw FennecException(
                FennecException.Code.BUILDER,
                "this object cannot be used as a fennecdb value: ${v::class.java.name}",
            )
        }
    }

    private inline fun list(n: Int, out: StringBuilder, item: (Int) -> Unit) {
        out.append('[')
        for (i in 0 until n) {
            if (i > 0) out.append(',')
            item(i)
        }
        out.append(']')
    }

    /**
     * What a NaN or an infinity is refused with, in every builder's words:
     * JSON has no word for one, and sent as `null` it was a null nobody
     * wrote, over the value it was stored on, and in a filter the rows
     * whose field is null.
     */
    fun unsendable(d: Double, what: String) = FennecException(
        FennecException.Code.BUILDER,
        "$what is $d, a number JSON cannot carry -- did you mean 'null'?",
    )

    /**
     * A `Double` as text that reads back as it, a whole one as an integer as
     * JavaScript writes it; `null` for a NaN or an infinity, which no
     * parameter holds ([Values.normalize]).
     */
    fun number(d: Double): String {
        if (d.isNaN() || d.isInfinite()) return "null"
        if (d == Math.floor(d) && Math.abs(d) < 1e15) return d.toLong().toString()
        return d.toString()
    }

    /**
     * An integer as every digit of it, where the engine's 64-bit int holds
     * it. Past that it is refused, never sent: the engine reads such digits
     * as a float, rounding them -- as `toDouble()` had rounded every
     * integer past 2^53 before the server saw it.
     */
    fun integer(n: BigInteger): String {
        if (n.bitLength() > 63) throw past(n.toString())
        return n.toString()
    }

    /**
     * A whole [BigDecimal] as [integer] -- its integer part's digits counted
     * before any is made, 1E+999999999 being whole -- and one with a
     * fraction as the `Double` nearest it, which is what the server reads
     * its digits as.
     */
    fun decimal(d: BigDecimal): String {
        val s = d.stripTrailingZeros()
        if (s.scale() > 0) return sent(d.toDouble())
        val n = if (s.precision().toLong() - s.scale() <= 19) s.toBigInteger() else null
        if (n == null || n.bitLength() > 63) throw past(d.toString())
        return n.toString()
    }

    /**
     * A [Number] of a kind named nowhere above -- Guava's `UnsignedLong`,
     * ICU's or Scala's decimals, a Clojure ratio, a caller's own -- by its
     * own text where its `Double` cannot be trusted with it. Below 1e15
     * [number] writes a whole double as the integer it is, every digit;
     * from there a double is an integer rounded once past 2^53, and past
     * its range an infinity, which is refused. So a text that is an
     * integer's digits goes as [integer] does, every digit or refused, and
     * any other -- a point, an exponent, a ratio -- is a fraction or a
     * float, and goes as the `Double` nearest it, as it went before. The
     * text tells them apart where `toLong()` cannot: a `DoubleAdder` of 1e19
     * saturates it, and one of 2^60 would go as an int.
     */
    fun other(v: Number): String {
        val d = v.toDouble()
        if (Math.abs(d) < 1e15) return number(d)
        val s = v.toString()
        val from = if (s.startsWith('-')) 1 else 0
        if (s.length == from) return sent(d)
        for (i in from until s.length) if (s[i] !in '0'..'9') return sent(d)
        // Its digits counted before a BigInteger is made of them: a Long
        // has 19.
        if (s.length - from - s.substring(from).takeWhile { it == '0' }.length > 19) throw past(s)
        return integer(BigInteger(s))
    }

    /** [number] of a kind [Values.normalize] does not look into. */
    private fun sent(d: Double): String = if (d.isFinite()) number(d) else throw unsendable(d, "value")

    private fun past(n: String) = FennecException(
        FennecException.Code.BUILDER,
        "$n is past a 64-bit int, the widest integer fennecdb holds",
    )

    /**
     * A `Float` as the shortest text that reads back as it through a
     * `Double`, which is how the engine reads a number: one -- 7.038531e-26
     * -- has a shortest text whose `Double` lies exactly between it and the
     * next `Float` and rounds away, and goes as its `Double`'s text.
     */
    fun number(f: Float): String {
        if (f.isNaN() || f.isInfinite()) return "null"
        if (f == Math.floor(f.toDouble()).toFloat() && Math.abs(f) < 1e7f) return f.toLong().toString()
        val short = f.toString()
        return if (short.toDouble().toFloat() == f) short else f.toDouble().toString()
    }

    fun quote(s: String, out: StringBuilder) {
        out.append('"')
        for (c in s) {
            when {
                c == '"' -> out.append("\\\"")
                c == '\\' -> out.append("\\\\")
                c == '\n' -> out.append("\\n")
                c == '\r' -> out.append("\\r")
                c == '\t' -> out.append("\\t")
                c == '\b' -> out.append("\\b")
                c == '\u000c' -> out.append("\\f")
                c < ' ' -> out.append("\\u").append(String.format(java.util.Locale.ROOT, "%04x", c.code))
                else -> out.append(c)
            }
        }
        out.append('"')
    }

    /**
     * A time as JavaScript's `toISOString` writes it -- UTC, to the
     * millisecond -- which the JS builder sends a `Date` as. By hand:
     * `java.time` is on Android from API 26 only.
     */
    fun iso(ms: Long): String {
        val days = Math.floorDiv(ms, 86_400_000L)
        val rest = ms - days * 86_400_000L
        // Howard Hinnant's days-to-civil.
        val z = days + 719_468
        val era = (if (z >= 0) z else z - 146_096) / 146_097
        val doe = z - era * 146_097
        val yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365
        val doy = doe - (365 * yoe + yoe / 4 - yoe / 100)
        val mp = (5 * doy + 2) / 153
        val d = doy - (153 * mp + 2) / 5 + 1
        val m = if (mp < 10) mp + 3 else mp - 9
        val y = yoe + era * 400 + (if (m <= 2) 1 else 0)
        return String.format(
            java.util.Locale.ROOT,
            "%04d-%02d-%02dT%02d:%02d:%02d.%03dZ",
            y, m, d, rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000,
        )
    }
}
