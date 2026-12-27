package com.fennecdb

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * What the library or the builder refused, and why. [code] is the kind:
 * the engine's ([Code.NOT_FOUND], [Code.DUPLICATE] ...), the boundary's
 * ([Code.MISUSE], [Code.LOCKED], [Code.PANIC]), or [Code.BUILDER] for a
 * chain the query builder refused before anything ran -- its message the JS
 * builder's, word for word.
 */
class FennecException internal constructor(
    val code: Code,
    message: String,
    /** The parameters the library asked for again as JSON (`exact`). */
    internal val exact: List<Int>? = null,
    /**
     * The HTTP status a server refused with ([FennecRemote]): 422 is an
     * idempotency key sent with another request. Null for the library's own.
     */
    val status: Int? = null,
    /**
     * The statement of a [FennecRemote.batch] that stopped it, from 0: the
     * write whose `require` was not met, the put whose id was taken.
     */
    val at: Int? = null,
    /** How many statements of a failed batch stayed applied: 0, since a batch lands whole, but for one holding a `compact`. */
    val completed: Int? = null,
    /**
     * The tenant's quota a server refused with ([FennecRemote] to a tenant node): "bytes" and "rows"
     * answer 507, and room is made by deleting; "streams", "held", "requests", "writes" and
     * "write_bytes" answer 429 with [retryAfter]. A string later releases may add to; null for any
     * other refusal.
     */
    val quota: String? = null,
    /**
     * Seconds to wait before sending again, where the server said: a quota's 429 to the millisecond
     * (`retry_after_ms`), a move's or a failover's 503 in whole seconds (`Retry-After`).
     */
    val retryAfter: Double? = null,
    /**
     * What a `require n else '<reason>'` that refused said ([Code.UNMET]):
     * the statement's own words, by which a caller tells "insufficient funds"
     * from "no such account" -- where [at] moves with every statement put in
     * front of it. From the library and a server alike; null where the
     * statement gave none.
     */
    val reason: String? = null,
    /**
     * The statement bound to the write (`create statement ... after`) that
     * refused it, by name: a guard's `require` not met, a write of its body
     * refused. From the library and the server's token alike, a scoped
     * token told the [reason] and no name; null otherwise.
     */
    val binding: String? = null,
    /**
     * The code a server named beside its words, its body's `code`
     * ([FennecRemote]): "token_expired" on a 401 for a token past its `exp`,
     * which a fresh token from its issuer cures. A later server may name
     * others; null for none, and for the library's own. Not [code], the
     * library's error kind: every SDK names the server's this way.
     */
    val errorCode: String? = null,
) : RuntimeException(message) {
    constructor(code: Code, message: String) : this(code, message, null)

    enum class Code(val value: Int) {
        TYPE(1), NOT_FOUND(2), EXISTS(3), DUPLICATE(4), CORRUPT(5), QUERY(6), IO(7), PLUGIN(8), READ_ONLY(9),
        DENIED(10), PANIC(11), MISUSE(12), LOCKED(13),
        /** A write's `require n` not met: it wrote another count, and was put back. */
        UNMET(14),
        /** A tenant's quota a server holds it to ([quota] names it). */
        QUOTA(15),
        BUILDER(100);

        companion object {
            fun of(value: Int): Code = entries.firstOrNull { it.value == value } ?: PANIC
        }
    }
}

/**
 * One value a `facet` counted and how many rows hold it. The value is any
 * JSON value the field holds -- a [String], a [Long], a [Row] for an
 * object -- and `null` counts the rows whose field is null.
 */
data class FacetCount(val value: Any?, val count: Long)

/**
 * A query's rows, and what its `facet` clause counted beside them as
 * [facets] -- empty when it asked none. A `List<Row>` itself, equal to any
 * list of the same rows, so a caller that took a list from [Query.rows] or
 * a live query takes this unchanged.
 */
class Rows(private val rows: List<Row>, val facets: Map<String, List<FacetCount>> = emptyMap()) : List<Row> by rows {
    override fun equals(other: Any?): Boolean = rows == other

    override fun hashCode(): Int = rows.hashCode()

    override fun toString(): String = rows.toString()
}

/** An answer to a statement. */
sealed class Answer {
    /**
     * Rows, and what the query's `facet` clause counted beside them: each
     * field asked, in the order asked, its values most first. Empty when
     * the query asked none.
     */
    data class Rows @JvmOverloads constructor(
        val columns: List<String>,
        override val rows: List<Row>,
        override val facets: Map<String, List<FacetCount>> = emptyMap(),
    ) : Answer()

    data class Affected(val count: Long) : Answer()

    data class Ok(val message: String) : Answer()

    data class Schemas(val collections: List<Row>) : Answer()

    /** The rows, or none. */
    open val rows: List<Row> get() = emptyList()

    /** What `facet` counted, by field; none unless the query asked. */
    open val facets: Map<String, List<FacetCount>> get() = emptyMap()

    /** The rows with the facets beside them. */
    // Named whole: inside Answer, `Rows` is the nested answer.
    val page: com.fennecdb.Rows get() = com.fennecdb.Rows(rows, facets)

    /** How many documents a write wrote, or 0. */
    val affected: Long get() = (this as? Affected)?.count ?: 0
}

/** `{"brand": [{"value": "acme", "count": 12}, ...], ...}` as the library's, the fields in the order asked. */
internal fun facetsOf(v: Row?): Map<String, List<FacetCount>> {
    if (v == null) return emptyMap()
    return v.entries.associateTo(LinkedHashMap()) { (field, counts) ->
        field to (counts as? List<*> ?: emptyList<Any?>()).map {
            val c = it as Row
            FacetCount(c["value"], c.long("count") ?: 0)
        }
    }
}

/** What [Fennec.changes] answers: the counter now, and the collections written -- `null`, everything stale. */
data class Changes(val seq: Long, val horizon: Long, val collections: List<String>?)

/**
 * A fennecdb database in a file on the device -- or in memory -- through the
 * native library (crates/fennec-ffi): the engine and the file format of the
 * server and the browser.
 *
 * ```kotlin
 * val db = Fennec.open(File(context.filesDir, "app.fennec").path)
 * db.execute("create collection todos (title text, done bool @hash)")
 * db.from("todos").insert(mapOf("title" to "milk", "done" to false))
 * val open = db.from("todos").where("done", false).rows()
 * ```
 *
 * The suspending calls run on [Dispatchers.IO]: a read waits for a write
 * under way, a write for its fsync. Java and code off the main thread call
 * the `...Blocking` ones. One instance is safe to share between threads;
 * open a file once in a process -- a second open of it is refused
 * ([FennecException.Code.LOCKED]), since two databases over one file
 * corrupt it.
 */
class Fennec private constructor(internal val handle: Long) : AutoCloseable {
    private val closed = AtomicBoolean(false)

    /** Counted down once the close let the file go, which a second `close()` waits for. */
    private val released = java.util.concurrent.CountDownLatch(1)

    /** The thread a close is running on. */
    @Volatile private var closer: Thread? = null

    /**
     * The library's calls under way, the writes among them -- which a live
     * query's look waits out -- and [CLOSING] once [close] has begun: one
     * word, so a call is counted in only while no close has begun, the
     * check and the count one compare-and-set ([enter]), and the close lets
     * the file go once none is left ([drained]). Checked apart from the
     * count, a call let in as the close began reached the library after
     * `fennec_close` and was refused as no database's, where the close says
     * it waits for the calls under way. A write's call costs the two atomic
     * operations its count of writes alone did.
     */
    private val calls = AtomicLong()

    /** Counted down by the last call to end, once a close waits for none to be left. */
    private val drained = java.util.concurrent.CountDownLatch(1)
    internal val lives = Lives(this)

    /**
     * By text, the parameters the library asked to have as JSON (`exact`):
     * a list of numbers it keeps as written -- a json field's, an
     * `[int]`'s, a `[float]`'s -- goes so at once from the text's second
     * call on, where sent apart as `f32`s it was refused and sent again,
     * two of the library's calls each time: 3.38 us a put of an `[int]` of
     * 8 beside a 128-dim vector against 2.12 (`ffi_bench lists`). Forgotten
     * past 256 texts, as the JavaScript client's are. Internal for the
     * tests.
     */
    internal val asked = java.util.concurrent.ConcurrentHashMap<String, Set<Int>>()

    /** The replica's sync, set once by [Fennec.Companion.sync]. */
    @Volatile internal var syncing: Replica? = null
        private set

    internal fun attach(r: Replica) {
        syncing = r
    }

    companion object {
        /** Writes wait in a buffer for [sync], [flush] or [close] rather than an fsync each. */
        const val NO_SYNC = 1

        /**
         * The file read into memory rather than mapped: for a file whose pages
         * may become unreadable while it is open, where a mapped page read
         * would be the process's end.
         */
        const val IN_MEMORY = 2

        /**
         * No compact on its own. Without it the library compacts the file
         * beside the calls once half of it is dead records -- versions
         * updates and deletes left behind -- and at least 64 MB.
         */
        const val NO_AUTO_COMPACT = 4

        /** The library's version. */
        @JvmStatic
        val version: String get() = String(FennecNative.version(), 1, FennecNative.version().size - 1, Charsets.UTF_8)

        /**
         * Opens the file at [path], made when missing. Blocking: the open reads
         * the file's index and links the vectors written since its graphs were
         * last saved, so it belongs off the main thread ([openAsync]).
         */
        @JvmStatic
        @JvmOverloads
        fun open(path: String, flags: Int = 0): Fennec {
            val digits = FennecNative.answer(FennecNative.open(path.encodeToByteArray(), flags))
            return Fennec(digits.toLong())
        }

        /** [open] on [Dispatchers.IO]. */
        suspend fun openAsync(path: String, flags: Int = 0): Fennec = withContext(Dispatchers.IO) { open(path, flags) }

        /** A database in memory alone. */
        @JvmStatic
        fun memory(): Fennec = Fennec(FennecNative.answer(FennecNative.openMemory()).toLong())
    }

    // ---------------------------------------------------------------- running

    /** Runs FennecQL -- one statement or several, which land together -- with [params] for `$1`, `$2` ... */
    suspend fun run(text: String, vararg params: Any?): Answer = runList(text, params.toList())

    suspend fun runList(text: String, params: List<Any?>): Answer = withContext(Dispatchers.IO) { answerBlocking(text, params) }

    /** The rows a statement answers. */
    suspend fun query(text: String, vararg params: Any?): List<Row> = runList(text, params.toList()).rows

    /** A write: how many documents it wrote. */
    suspend fun execute(text: String, vararg params: Any?): Long = runList(text, params.toList()).affected

    /** [run], on the calling thread. */
    fun runBlocking(text: String, vararg params: Any?): Answer = answerBlocking(text, params.toList())

    /** [query], on the calling thread. */
    fun queryBlocking(text: String, vararg params: Any?): List<Row> = answerBlocking(text, params.toList()).rows

    /** [execute], on the calling thread. */
    fun executeBlocking(text: String, vararg params: Any?): Long = answerBlocking(text, params.toList()).affected

    /** The query builder over a collection: `db.from("todos").where("done", false).rows()`. */
    fun from(collection: String): Query = Query.from(collection).bind { text, params -> runList(text, params) }

    /**
     * Calls the named statement [name] (`create statement`) with [args], a map
     * of values by name: `call <name> $1` through [run], the arguments one
     * parameter. [claims] are the caller's, a signed-in user's, as a token's
     * would be -- `as $2` -- and are held to the types the statement declares
     * (`claims (sub text)`); a statement that declares none is called with
     * none. The answer is what the statement's last statement answers: the
     * rows of a `get` or a `returning`, or how many documents it wrote.
     * Refused with the engine's words ([FennecException.Code.QUERY]) on a
     * synced database ([Fennec.Companion.sync]): a replica holds its shapes'
     * rows, not its server's statements, so the call goes to the server
     * through its HTTP client ([FennecRemote.call]). A local database holds
     * a write back for nothing, so there is no wait here, nor an idempotency
     * key: both are the server's.
     *
     * ```kotlin
     * db.call("transfer", mapOf("from" to 1, "to" to 2, "amount" to 300))
     * db.call("mine", claims = mapOf("sub" to "alice")).rows
     * ```
     */
    suspend fun call(name: String, args: Map<String, Any?>? = null, claims: Map<String, Any?>? = null): Answer {
        val st = Call.of(name, args, claims).toCall()
        return runList(st.text, st.params)
    }

    /** [call], on the calling thread. */
    @JvmOverloads
    fun callBlocking(name: String, args: Map<String, Any?>? = null, claims: Map<String, Any?>? = null): Answer {
        val st = Call.of(name, args, claims).toCall()
        return answerBlocking(st.text, st.params)
    }

    /**
     * The named statements this database holds (`statements`): each one's
     * signature, whether it writes, its comment, why the schema broke it and
     * what a binding is bound to. A scheduled one is listed with its clock,
     * though the library runs none: a server's file opened here keeps its
     * schedules for the server that next opens it.
     */
    suspend fun statements(): List<NamedStatement> = query("statements").map(NamedStatement::of)

    /** [statements], on the calling thread. */
    fun statementsBlocking(): List<NamedStatement> = queryBlocking("statements").map(NamedStatement::of)

    internal fun answerBlocking(text: String, params: List<Any?>, quiet: Boolean = false): Answer {
        enter(writing = !quiet)
        try {
            val values = params.map { Values.normalize(it) }
            // Looked up only where a list of numbers is among the
            // parameters, so a call with none pays nothing.
            var asJson = if (values.any { Values.vector(it) != null }) asked[text] ?: emptySet() else emptySet()
            while (true) {
                try {
                    return answer(text, values, asJson)
                } catch (e: FennecException) {
                    // A field keeping a list of numbers as written: those the
                    // library asks for go again inside the JSON, and so at
                    // once the next time. Never a place sent as JSON already:
                    // those it names are new, so this ends.
                    val more = asJson + (e.exact ?: throw e)
                    if (more == asJson) throw e
                    asJson = more
                    if (asked.size >= 256 && !asked.containsKey(text)) asked.clear()
                    asked[text] = more
                }
            }
        } finally {
            leave(writing = !quiet)
            if (!quiet) {
                // After an error too: a text that failed may follow statements
                // that wrote, and the change ring says what landed.
                lives.touch()
                // A write to a synced collection left a request for the server due.
                syncing?.poll()
            }
        }
    }

    internal val writing: Boolean get() = calls.get() and WRITES != 0L

    /**
     * A call into the library begun -- a write, which a live query's look
     * waits out, where [writing] -- or refused once [close] has begun.
     * Internal for the tests too, which hold a call under way across a
     * burst or a close.
     */
    internal fun enter(writing: Boolean = false) {
        val by = if (writing) CALL + WRITE else CALL
        while (true) {
            val n = calls.get()
            if (n and CLOSING != 0L) throw FennecException(FennecException.Code.MISUSE, "the database was closed")
            if (calls.compareAndSet(n, n + by)) return
        }
    }

    /** The call [enter] began, ended: a close waiting for the last one goes on. */
    internal fun leave(writing: Boolean = false) {
        if (calls.addAndGet(-(if (writing) CALL + WRITE else CALL)) == CLOSING) drained.countDown()
    }

    /** [f], a call into the library: counted in by [enter], refused once a close has begun. */
    internal inline fun <T> calling(f: () -> T): T {
        enter()
        try {
            return f()
        } finally {
            leave()
        }
    }

    /** Whether a close has begun, and so waits for the calls under way: internal for the tests. */
    internal val closing: Boolean get() = calls.get() and CLOSING != 0L

    /**
     * Runs [text]: the vectors among the parameters -- a [FloatArray], or a
     * list of finite numbers, which the engine reads as a vector either way
     * -- go over as their bytes, their place `null` in the JSON, unless
     * [asJson] names them. Written out as text and read back, a 128-dim
     * vector's digits took a put from 4.6 us to 23.3 (`make ffi-bench`).
     */
    private fun answer(text: String, params: List<Any?>, asJson: Set<Int>): Answer {
        val json = params.toMutableList()
        val vectors = java.io.ByteArrayOutputStream()
        params.forEachIndexed { i, p ->
            if (i in asJson) return@forEachIndexed
            val f = Values.vector(p) ?: return@forEachIndexed
            json[i] = null
            val b = java.nio.ByteBuffer.allocate(8 + 4 * f.size).order(java.nio.ByteOrder.LITTLE_ENDIAN)
            // Marked exact where each Float is the number handed: an `[int]`
            // or a `[float]` takes it as it came, in one call
            // (`fennec_abi::EXACT`).
            b.putInt(if (Values.exact(p)) i or (1 shl 31) else i).putInt(f.size)
            // A -0 goes as 0, as JSON writes it: either way, one vector.
            for (x in f) b.putFloat(if (x == 0f) 0f else x)
            vectors.write(b.array())
        }
        val out = FennecNative.answer(
            FennecNative.query(
                handle,
                text.encodeToByteArray(),
                Json.write(json).encodeToByteArray(),
                if (vectors.size() == 0) null else vectors.toByteArray(),
            ),
        )
        return decode(Json.parse(out) as Row)
    }

    private fun decode(v: Row): Answer = when (v.string("kind")) {
        "rows" -> {
            val r = v.row("result")
            Answer.Rows(
                r?.list("columns")?.map { it as String } ?: emptyList(),
                r?.list("rows")?.map { it as Row } ?: emptyList(),
                facetsOf(r?.row("facets")),
            )
        }
        "affected" -> Answer.Affected(v.long("count") ?: 0)
        "ok" -> Answer.Ok(v.string("message") ?: "")
        "schemas" -> Answer.Schemas(v.list("collections")?.map { it as Row } ?: emptyList())
        else -> throw FennecException(FennecException.Code.QUERY, "an answer of no kind the binding knows: $v")
    }

    // ---------------------------------------------------------------- changes

    /** What changed since [since]: the counter now, and the collections written. */
    fun changes(since: Long): Changes {
        val v = Json.parse(calling { FennecNative.answer(FennecNative.changes(handle, since)) }) as Row
        return Changes(
            v.long("seq") ?: 0,
            v.long("horizon") ?: 0,
            v.list("collections")?.map { it as String },
        )
    }

    // ------------------------------------------------------------- durability

    /** Every write so far on disk, written and fsynced, the fsync with no lock held. */
    suspend fun sync() = withContext(Dispatchers.IO) { syncBlocking() }

    fun syncBlocking() {
        calling { FennecNative.answer(FennecNative.sync(handle)) }
    }

    /**
     * Every write so far handed to the system, no fsync: it outlives the app
     * being killed, not the device losing power -- microseconds, what an app
     * does in `onStop`.
     */
    suspend fun flush() = withContext(Dispatchers.IO) { flushBlocking() }

    fun flushBlocking() {
        calling { FennecNative.answer(FennecNative.flush(handle)) }
    }

    /** The file written anew as an image of the database, graphs and all: the next open links nothing. */
    suspend fun checkpoint() = withContext(Dispatchers.IO) { checkpointBlocking() }

    fun checkpointBlocking() {
        calling { FennecNative.answer(FennecNative.checkpoint(handle)) }
    }

    /**
     * Builds the hash, text, ordered and sparse indexes an open leaves for
     * their first read, so the first search does not pay for its index (a
     * `@text` index of 100 000 products: 141 ms): those [only] names --
     * collections and `collection.field`s -- or every one. Each under the
     * read lock on its own, so reads go on beside it. Answers how many it
     * built; call it after the open, as the app starts.
     */
    suspend fun warm(only: List<String> = emptyList()): Int = withContext(Dispatchers.IO) { warmBlocking(only) }

    @JvmOverloads
    fun warmBlocking(only: List<String> = emptyList()): Int {
        val out = calling { FennecNative.answer(FennecNative.warm(handle, only.joinToString(",").encodeToByteArray())) }
        return ((Json.parse(out) as? Row)?.long("built") ?: 0L).toInt()
    }

    /**
     * Saves the graphs, syncs and lets the file go; the live queries stop, and a replica's sync, its
     * token provider's coroutine cancelled. Waits for the calls under way, each answered as it would
     * have been; a call made once the close has begun is refused, MISUSE "the database was closed".
     * A close called while another runs waits for it: returning at once, it let its caller open the
     * file again before the first had let it go.
     */
    override fun close() {
        if (!closed.compareAndSet(false, true)) {
            // One from within the close, of a collector it ended and `Dispatchers.Unconfined` resumed in
            // its place, waited for itself.
            if (closer !== Thread.currentThread()) uninterruptibly { released.await() }
            return
        }
        closer = Thread.currentThread()
        try {
            // No call begins from here; those under way are waited for below.
            val under = calls.getAndAdd(CLOSING)
            syncing?.stop()
            lives.clear()
            if (under != 0L) uninterruptibly { drained.await() }
            FennecNative.answer(FennecNative.close(handle))
        } finally {
            closer = null
            released.countDown()
        }
    }
}

/** [Fennec]'s count of the library's calls under way: a call, in the low 31 bits. */
private const val CALL = 1L

/** A write among them, in the next 31. */
private const val WRITE = 1L shl 31

/** The writes' bits. */
private const val WRITES = ((1L shl 31) - 1) shl 31

/** The close begun: no call is counted in after it. */
private const val CLOSING = 1L shl 62

/**
 * [wait] to its end, an interrupt kept for after it: a close's waits. Cut
 * short, a close interrupted -- a worker of an executor shut down with
 * `shutdownNow`, a test's timeout -- threw before `fennec_close` with the
 * close marked begun, so the file stayed locked to the process and every
 * close after returned at once. A library call always ends, so the wait
 * does too.
 */
internal inline fun <T> uninterruptibly(wait: () -> T): T {
    var interrupted = false
    try {
        while (true) {
            try {
                return wait()
            } catch (e: InterruptedException) {
                interrupted = true
            }
        }
    } finally {
        if (interrupted) Thread.currentThread().interrupt()
    }
}

/** What a parameter or a document's field may be, and how it goes. */
internal object Values {
    /**
     * A value as it goes into the parameters: a [java.util.Date] or an
     * `Instant` as the text JavaScript's `toISOString` writes, which the JS
     * builder sends a `Date` as, inside lists and maps too. A NaN and an
     * infinity are refused ([Json.unsendable]), named by [what] -- the
     * field the builder binds it for -- or else by the member it stands in.
     */
    fun normalize(v: Any?, what: String? = null, member: String = "value"): Any? = when (v) {
        null, is String, is Boolean, is IntArray, is LongArray -> v
        is Double -> if (v.isFinite()) v else throw Json.unsendable(v, what ?: member)
        is Float -> if (v.isFinite()) v else throw Json.unsendable(v.toDouble(), what ?: member)
        is Number -> v
        is FloatArray ->
            if (finite(v)) v else throw Json.unsendable(v.first { !it.isFinite() }.toDouble(), what ?: member)
        is DoubleArray -> v.also { for (x in v) if (!x.isFinite()) throw Json.unsendable(x, what ?: member) }
        is java.util.Date -> Json.iso(v.time)
        is Map<*, *> -> LinkedHashMap<String, Any?>().also { m ->
            v.forEach { (k, x) -> k.toString().let { m[it] = normalize(x, what, it) } }
        }
        // A list of numbers is a vector's, hundreds of them.
        is List<*> -> v.map { if (it is Double && it.isFinite()) it else normalize(it, what, member) }
        is Array<*> -> v.map { normalize(it, what, member) }
        is CharSequence -> v.toString()
        // A param is bound where a whole value stands, never from inside a
        // list or a json value, a query is a value only as an `in`'s list,
        // and the others are the statement's text: refused in every
        // builder's words (builder-golden.json).
        is Param -> throw noValue(" (a param() inside a value)")
        is Query -> throw noValue(" (a query is one only as an `in`'s list)")
        is Computed -> throw noValue(" (an ${if (v.sql == null) "inc" else "expr"}() where a plain value goes)")
        is Cond -> throw noValue(" (a condition where a plain value goes)")
        else -> instant(v) ?: throw noValue(": ${v.javaClass.name}")
    }

    private fun noValue(what: String) =
        FennecException(FennecException.Code.BUILDER, "this object cannot be used as a fennecdb value$what")

    /**
     * Whether a vector holds finite numbers alone: one past the greatest
     * finite magnitude's bits leaves `over` negative. With no branch a
     * number, since a builder's vector is asked twice on its way.
     */
    private fun finite(v: FloatArray): Boolean {
        var over = 0
        for (x in v) over = over or (0x7f7fffff - (x.toRawBits() and 0x7fffffff))
        return over >= 0
    }

    /**
     * A value kept for the statement that binds it: a [Param] as itself, which
     * the binder numbers once, every other value as [normalize] has it.
     */
    fun held(v: Any?, what: String): Any? = if (v is Param) v else normalize(v, what)

    /** `java.time.Instant`, which Android has from API 26: by name, so older ones load this class. */
    private fun instant(v: Any): String? {
        if (v.javaClass.name != "java.time.Instant") return null
        return Json.iso(v.javaClass.getMethod("toEpochMilli").invoke(v) as Long)
    }

    /**
     * Whether each Float of [vector]'s is the number it was made of: a
     * [FloatArray]'s are, an integer of at most 2^24 in size is, and a
     * Double a Float holds is (`0.5`) -- where `0.1` and 16777217 are not.
     */
    fun exact(v: Any?): Boolean {
        val whole = { l: Long -> l >= -(1L shl 24) && l <= (1L shl 24) }
        val held = { d: Double -> d.toFloat().toDouble() == d }
        return when (v) {
            is FloatArray -> true
            is DoubleArray -> v.all(held)
            is List<*> -> v.all {
                when (it) {
                    is Float -> true
                    is Double -> held(it)
                    is Int -> whole(it.toLong())
                    is Long -> whole(it)
                    is Short, is Byte -> true
                    else -> false
                }
            }
            else -> false
        }
    }

    /** A vector: a [FloatArray], or a list of finite numbers. */
    fun vector(v: Any?): FloatArray? {
        when (v) {
            is FloatArray -> return v.takeIf { it.isNotEmpty() }
            is DoubleArray -> return if (v.isNotEmpty() && v.all { it.isFinite() }) FloatArray(v.size) { v[it].toFloat() } else null
            is List<*> -> {
                if (v.isEmpty()) return null
                val out = FloatArray(v.size)
                for ((i, x) in v.withIndex()) {
                    val d = (x as? Number)?.toDouble() ?: return null
                    if (!d.isFinite()) return null
                    out[i] = d.toFloat()
                }
                return out
            }
            else -> return null
        }
    }
}
