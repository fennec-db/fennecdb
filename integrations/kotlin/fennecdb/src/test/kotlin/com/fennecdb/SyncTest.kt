package com.fennecdb

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.nio.file.Files
import java.util.Collections
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

/**
 * A fennec-server the tests start, kill and start again on its port: the
 * binary `cargo build -p fennec-server` makes, named by `fennec.server` (or
 * `FENNEC_SERVER`), as `make kotlin-test` passes it.
 */
class Server(name: String, private val tenantRows: Int? = null, private val token: String? = null) {
    private val dir: File = Files.createTempDirectory("fennecdb-kotlin-$name").toFile()
    private val file = File(dir, "server.fennec").path
    private var process: Process? = null
    var port = 0
        private set

    /** With [tenantRows], a tenant node (`--dir`) holding each tenant to that many rows: tenant `acme`. */
    val url get() = "http://127.0.0.1:$port" + (if (tenantRows == null) "" else "/t/acme")

    init {
        start(0)
        if (tenantRows != null) {
            val c = java.net.URL("http://127.0.0.1:$port/_admin/tenants/acme").openConnection() as java.net.HttpURLConnection
            c.requestMethod = "PUT"
            c.setRequestProperty("Authorization", "Bearer adm")
            check(c.responseCode == 201) { "the tenant was not made: ${c.responseCode}" }
            c.disconnect()
        }
        run("create collection tasks (key text @unique, title text, status text @hash, priority int)")
        run(
            """put tasks [{key: "a", title: "one", status: "open", priority: 1},
                          {key: "b", title: "two", status: "open", priority: 5},
                          {key: "c", title: "three", status: "closed", priority: 3}]""",
        )
    }

    fun start(port: Int) {
        val binary = System.getProperty("fennec.server") ?: System.getenv("FENNEC_SERVER")
            ?: File("../../../target/debug/fennec-server").absolutePath
        val at = when (tenantRows) {
            null -> listOf("--file", file)
            else -> listOf("--dir", file, "--admin-token", "adm", "--tenant-max-rows", "$tenantRows")
        }
        val asks = token?.let { listOf("--http-token", it) } ?: emptyList()
        val p = ProcessBuilder(listOf(binary, "--http", "127.0.0.1:$port", "--sync", "always") + at + asks)
            .redirectOutput(ProcessBuilder.Redirect.DISCARD)
            .start()
        process = p
        val err = p.errorStream.bufferedReader()
        val seen = StringBuilder()
        while (true) {
            val line = err.readLine() ?: throw IllegalStateException("fennec-server did not start: $seen")
            seen.appendLine(line)
            val m = Regex("listening on: http://127\\.0\\.0\\.1:(\\d+) ").find(line) ?: continue
            this.port = m.groupValues[1].toInt()
            // The rest of its output goes nowhere.
            Thread { runCatching { err.readText() } }.apply { isDaemon = true }.start()
            return
        }
    }

    /** Killed, as a crash would: no checkpoint, no goodbye. */
    fun kill() {
        process?.destroyForcibly()?.waitFor(10, TimeUnit.SECONDS)
        process = null
    }

    /** Started again over its file, on the port it had. */
    fun restart() = start(port)

    fun run(text: String): Answer = Fennec.connect(url, token).runBlocking(text)

    fun stop() {
        kill()
        dir.deleteRecursively()
    }
}

class SyncTest {
    private val servers = mutableListOf<Server>()
    private val open = Shape("tasks", where = mapOf("status" to "open"), key = "key")

    private fun server(name: String) = Server(name).also { servers.add(it) }

    private fun path(name: String) = File(Files.createTempDirectory("fennecdb-kotlin-replica-$name").toFile(), "app.fennec").path

    @AfterTest
    fun stop() = servers.forEach { it.stop() }

    /** Waits until [done] holds, or fails after ten seconds. */
    private suspend fun eventually(what: String, done: suspend () -> Boolean) {
        runCatching { withTimeout(10_000) { while (!done()) delay(10) } }
        assertTrue(done(), "timed out waiting for $what")
    }

    /**
     * The replica offline before the next write: `setOnline` puts the
     * signal on the sync's queue, and an event already on it -- a stream's
     * bytes, a status -- runs the engine first, which sends what a write
     * made meanwhile queued. The quota test's insert went out and was
     * refused and put back before the read that was to find it ([one]), 8
     * runs in 593 in containers of three CPUs, four at once beside four
     * busy loops, none in 595 since: `refresh` returns once the queue has
     * reached the signal.
     */
    private suspend fun offline(db: Fennec) {
        db.replica!!.setOnline(false)
        assertEquals(SyncStatus.State.OFFLINE, db.replica!!.refresh().state)
    }

    private suspend fun titles(db: Fennec) = db.from("tasks").select("title").order("title").rows().map { it.string("title") }

    @Test
    fun theSeedFillsTheReplicaWithTheShape() = runBlocking {
        val s = server("seed")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("seed"))
        db.replica!!.ready()
        assertEquals(listOf("one", "two"), titles(db))
        assertEquals(SyncStatus.State.ONLINE, db.replica!!.refresh().state)
        // Reads are the file's: the server gone, they go on.
        s.kill()
        assertEquals(2L, db.from("tasks").count())
        db.close()
    }

    /**
     * A 401 hands the provider why -- no token sent (`hadToken` false) --
     * and the status says the same while the sync waits. A provider that
     * threw, its issuer out of reach, is named by the status -- its `token`
     * FAILED, its error why -- and asked again at `resume()`; the token it
     * hands over then refused too,
     * it is asked once more after a wait, as `attempt` 2. A lambda asking
     * nothing, as before 1.0, still takes.
     */
    @Test
    fun aTokenProviderIsHandedWhyATokenIsWanted() = runBlocking {
        val s = Server("token", token = "right").also { servers.add(it) }
        val asked = Collections.synchronizedList(mutableListOf<TokenRefusal>())
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("token"), tokenProvider = { refusal ->
            val n = synchronized(asked) { asked.add(refusal); asked.size }
            when (n) {
                1 -> throw java.net.ConnectException("the issuer is out of reach")
                2 -> "wrong"
                else -> "right"
            }
        })
        val first = TokenRefusal(hadToken = false, attempt = 1)
        eventually("the first ask") { asked.size == 1 }
        eventually("the status naming the provider's failure") {
            db.replica!!.refresh().error?.message == "the token provider failed: the issuer is out of reach"
        }
        assertEquals(TokenWait(TokenWait.Stage.FAILED, first), db.replica!!.status.value.token)
        db.replica!!.resume()
        db.replica!!.ready()
        assertEquals(listOf(first, first, TokenRefusal(hadToken = true, attempt = 2)), asked.toList())
        assertTrue(asked.none { it.expired || it.errorCode != null })
        assertEquals(null, db.replica!!.refresh().token)
        assertTrue(TokenRefusal("token_expired").expired)
        assertEquals(listOf("one", "two"), titles(db))
        db.close()

        val before = Fennec.sync(url = s.url, token = "wrong", shapes = listOf(open), path = path("token-before"), tokenProvider = { "right" })
        before.replica!!.ready()
        assertEquals(listOf("one", "two"), titles(before))
        before.close()
    }

    /**
     * A provider at work is called once: `resume()` while it is asks
     * nothing, nor does the ask after the app's own token, refused, waited
     * for -- the provider's answer answers it, and the replica goes on.
     */
    @Test
    fun aTokenProviderAtWorkIsCalledOnce() = runBlocking {
        val s = Server("token-once", token = "right").also { servers.add(it) }
        val asked = Collections.synchronizedList(mutableListOf<TokenRefusal>())
        val gate = CompletableDeferred<Unit>()
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("token-once"), tokenProvider = { refusal ->
            asked.add(refusal)
            gate.await()
            "right"
        })
        eventually("the first ask") { asked.size == 1 }
        db.replica!!.resume()
        db.replica!!.setToken("wrong")
        eventually("the ask after the wait") {
            db.replica!!.refresh().token == TokenWait(TokenWait.Stage.ASKED, TokenRefusal(hadToken = true, attempt = 2))
        }
        db.replica!!.resume()
        gate.complete(Unit)
        db.replica!!.ready()
        assertEquals(listOf(TokenRefusal(hadToken = false, attempt = 1)), asked.toList())
        assertEquals(listOf("one", "two"), titles(db))
        db.close()
    }

    /**
     * A provider still at work -- waiting on a sign-in that never comes -- has its coroutine cancelled
     * by the close, where it went on after it on a thread of its own, holding the replica and its
     * closed database.
     */
    @Test
    fun aTokenProviderAtWorkIsCancelledByTheClose() = runBlocking {
        val s = Server("token-close", token = "right").also { servers.add(it) }
        val asked = CompletableDeferred<Unit>()
        val cancelled = CompletableDeferred<Unit>()
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("token-close"), tokenProvider = {
            asked.complete(Unit)
            try {
                awaitCancellation()
            } finally {
                cancelled.complete(Unit)
            }
        })
        withTimeout(10_000) { asked.await() }
        db.close()
        withTimeout(10_000) { cancelled.await() }
    }

    /**
     * A wait at the close or after it -- `pushed()` with a write still pending -- is refused as the
     * closed database's misuse, where one at it waited on a status nothing changed again and one
     * after it met the stopped queue's own refusal.
     */
    @Test
    fun aWaitAtOrAfterTheCloseIsRefusedAsClosed() = runBlocking {
        val s = server("wait-close")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("wait-close"))
        val replica = db.replica!!
        replica.ready()
        offline(db)
        db.from("tasks").insert(mapOf("title" to "kept", "status" to "open"))
        // Undispatched, its refresh is on the queue before this one, so answered before the close:
        // `at` goes on to wait on the status, not on a queue the close stopped.
        val at = async(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) { runCatching { replica.pushed() }.exceptionOrNull() }
        assertEquals(1, replica.refresh().pending)
        db.close()
        val after = runCatching { replica.pushed() }.exceptionOrNull()
        for (e in listOf(withTimeout(10_000) { at.await() }, after, runCatching { replica.ready() }.exceptionOrNull())) {
            val refused = e as? FennecException
            assertEquals(FennecException.Code.MISUSE to "the database was closed", refused?.code to refused?.message, "$e")
        }
        assertEquals(1, replica.status.value.pending)
    }

    /**
     * A close from a collector of the status, on a thread of its own and on the sync's, where
     * [Dispatchers.Unconfined] -- and a test's eager dispatcher -- resumes it: there the close waited
     * for the queue it stood on, for good. A scope of its own, which a failure does not wait for.
     */
    @Test
    fun aCloseFromACollectorOfTheStatusComesBack() = runBlocking {
        val s = server("listen-close")
        for (on in listOf(Dispatchers.IO, Dispatchers.Unconfined)) {
            val path = path("listen-close")
            val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path)
            val replica = db.replica!!
            replica.ready()
            val closed = CompletableDeferred<Unit>()
            val listening = CoroutineScope(on).launch {
                replica.status.first { it.state == SyncStatus.State.OFFLINE }
                db.close()
                closed.complete(Unit)
            }
            replica.setOnline(false)
            assertNotNull(withTimeoutOrNull(10_000) { closed.await() }, "the close, from $on")
            listening.join()
            Fennec.open(path).close()
        }
    }

    @Test
    fun aLiveQueryRunsAgainOnAServerWrite() = runBlocking {
        val s = server("live")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("live"))
        db.replica!!.ready()
        val seen = Collections.synchronizedList(ArrayList<List<String?>>())
        val job = launch(Dispatchers.IO) {
            db.live(db.from("tasks").select("title").order("title")).collect { rows -> seen.add(rows.map { it.string("title") }) }
        }
        eventually("the first rows") { seen.size >= 1 }
        s.run("""put tasks {key: "d", title: "four", status: "open"}""")
        eventually("the server's write") { seen.lastOrNull() == listOf("four", "one", "two") }
        job.cancel()
        db.close()
    }

    @Test
    fun anOptimisticWriteShowsAtOnceAndLands() = runBlocking {
        val s = server("optimistic")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("optimistic"))
        db.replica!!.ready()
        // Offline, nothing is sent: the server's answer cannot replace the
        // row before it is read (see aRefusedWriteIsPutBack).
        offline(db)
        db.from("tasks").insert(mapOf("title" to "new", "status" to "open", "priority" to 2))
        // At once, under a temporary id.
        assertTrue((db.from("tasks").where("title", "new").first()!!.long("id") ?: 0) >= 1L shl 52)
        db.replica!!.setOnline(true)
        db.replica!!.pushed()
        eventually("the server's copy in place of the temporary row") {
            val rows = db.from("tasks").where("title", "new").rows()
            rows.size == 1 && rows[0].long("id")!! < 1L shl 52
        }
        assertEquals(1, s.run("""get tasks where title = "new"""").rows.size)
        // An update and a delete go the same way.
        db.from("tasks").where("key", "a").update(mapOf("title" to "ONE"))
        db.from("tasks").where("key", "b").delete()
        db.replica!!.pushed()
        assertEquals(1, s.run("""get tasks where title = "ONE"""").rows.size)
        assertEquals(0, s.run("""get tasks where key = "b"""").rows.size)
        db.close()
    }

    @Test
    fun aRefusedWriteIsPutBack() = runBlocking {
        val s = server("refused")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("refused"))
        db.replica!!.ready()
        val refused = Collections.synchronizedList(ArrayList<Refusal>())
        // Subscribed before `launch` returns: started on a pool thread after
        // a 50 ms head start, the collector could miss the refusal, which a
        // SharedFlow keeps for no one.
        val job = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) { db.replica!!.refusals.collect { refused.add(it) } }
        // Offline, nothing is sent, so the row is read before the server
        // can refuse it: online, the 409 came back and the row was put back
        // before the test read it, on a loaded runner ([one, two]).
        offline(db)
        // The server's key is @unique; the replica's a plain hash.
        db.from("tasks").insert(mapOf("key" to "a", "title" to "dup", "status" to "open"))
        assertEquals(listOf("dup", "one", "two"), titles(db))
        db.replica!!.setOnline(true)
        eventually("the refusal") { refused.isNotEmpty() }
        assertEquals(409, refused[0].status)
        assertEquals(null, refused[0].quota)
        eventually("the write put back") { titles(db) == listOf("one", "two") }
        assertEquals(409, db.replica!!.refresh().error?.status)
        assertEquals(0, db.replica!!.refresh().pending)
        job.cancel()
        db.close()
    }

    /**
     * `insertNew` is FennecQL's `insert`, which the replica's state machine
     * applies as an insert (integrations/sync-scenarios.json): an id the
     * replica holds is refused here, nothing sent, and one only the server
     * holds is its 409, the row put back.
     */
    @Test
    fun anInsertNewOfAHeldIdIsRefusedAndPutBack() = runBlocking {
        val s = server("insertnew")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("insertnew"))
        db.replica!!.ready()
        val refused = Collections.synchronizedList(ArrayList<Refusal>())
        val job = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) { db.replica!!.refusals.collect { refused.add(it) } }
        offline(db)
        // Row 1 is in the replica: refused at once, where `insert` would write over it.
        assertFailsWith<FennecException> {
            db.from("tasks").insertNew(mapOf("id" to 1, "key" to "x", "title" to "again", "status" to "open"))
        }
        assertEquals(listOf("one", "two"), titles(db))
        assertEquals(0, db.replica!!.refresh().pending)
        // Row 3 is the server's alone (closed, outside the shape): taken here, refused there.
        assertEquals(1L, db.from("tasks").insertNew(mapOf("id" to 3, "key" to "y", "title" to "taken", "status" to "open")))
        assertEquals(listOf("one", "taken", "two"), titles(db))
        db.replica!!.setOnline(true)
        eventually("the refusal") { refused.isNotEmpty() }
        assertEquals(409, refused[0].status)
        job.cancel()
        eventually("the write put back") { titles(db) == listOf("one", "two") }
        db.close()
    }

    /**
     * A require's reason goes with its write, and comes back with the refusal
     * that puts it back; one the replica finds unmet says it at once, nothing sent.
     */
    @Test
    fun aRequiresReasonComesBackWithItsRefusal() = runBlocking {
        val s = server("reason")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("reason"))
        db.replica!!.ready()
        val refused = Collections.synchronizedList(ArrayList<Refusal>())
        val job = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) { db.replica!!.refusals.collect { refused.add(it) } }
        val local = assertFailsWith<FennecException> {
            db.from("tasks").where("key", "zzz").delete(require = 1, reason = "no such task")
        }
        assertEquals(FennecException.Code.UNMET, local.code, local.message)
        assertEquals("no such task", local.reason)
        // Offline, the server's row goes while the replica still holds it:
        // the write's count is met here and not there, whichever of the
        // stream and the write the server meets first.
        offline(db)
        s.run("""del tasks where key = "a"""")
        db.from("tasks").where("key", "a").update(mapOf("title" to "X"), require = 1, reason = "the task was taken")
        db.replica!!.setOnline(true)
        eventually("the refusal") { refused.isNotEmpty() }
        assertEquals(412, refused[0].status)
        assertEquals("the task was taken", refused[0].reason)
        eventually("the write put back") { titles(db) == listOf("two") }
        job.cancel()
        db.close()
    }

    @Test
    fun aWriteATenantsQuotaRefusesIsPutBackAndTheDeleteBehindItGoes() = runBlocking {
        // A tenant node holding each tenant to the three rows it has.
        val s = Server("quota", tenantRows = 3).also { servers.add(it) }
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("quota"))
        db.replica!!.ready()
        val refused = Collections.synchronizedList(ArrayList<Refusal>())
        val job = launch(Dispatchers.IO, start = CoroutineStart.UNDISPATCHED) { db.replica!!.refusals.collect { refused.add(it) } }
        // Offline, so both are made before the server answers either.
        offline(db)
        db.from("tasks").insert(mapOf("key" to "d", "title" to "four", "status" to "open"))
        db.from("tasks").where("key", "b").delete()
        assertEquals(listOf("four", "one"), titles(db))
        db.replica!!.setOnline(true)
        eventually("the refusal") { refused.isNotEmpty() }
        assertEquals(507, refused[0].status)
        assertEquals("rows", refused[0].quota)
        // The insert put back, and the delete behind it landed.
        eventually("the queue answered") { db.replica!!.refresh().pending == 0 }
        assertEquals(listOf("one"), titles(db))
        assertEquals("rows", db.replica!!.refresh().error?.quota)
        assertTrue(s.run("get tasks where key = \"b\"").rows.isEmpty())
        job.cancel()
        db.close()
    }

    @Test
    fun aServerKilledAndStartedAgainIsCaughtUpWith() = runBlocking {
        val s = server("restart")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("restart"))
        db.replica!!.ready()
        s.kill()
        eventually("offline") { db.replica!!.status.value.state == SyncStatus.State.OFFLINE }
        // A write while it is down waits in the file.
        db.from("tasks").insert(mapOf("title" to "while down", "status" to "open"))
        assertEquals(1, db.replica!!.refresh().pending)
        s.restart()
        s.run("""put tasks {key: "e", title: "after", status: "open"}""")
        db.replica!!.resume()
        eventually("caught up both ways") {
            titles(db) == listOf("after", "one", "two", "while down") && db.replica!!.refresh().pending == 0
        }
        assertEquals(1, s.run("""get tasks where title = "while down"""").rows.size)
        db.close()
    }

    @Test
    fun pendingWritesOutliveAReopen() = runBlocking {
        val s = server("reopen")
        val path = path("reopen")
        var db = Fennec.sync(url = s.url, shapes = listOf(open), path = path)
        db.replica!!.ready()
        s.kill()
        db.from("tasks").insert(mapOf("title" to "kept", "status" to "open"))
        db.from("tasks").where("key", "a").update(mapOf("title" to "ONE"))
        assertEquals(2, db.replica!!.refresh().pending)
        db.close()

        db = Fennec.sync(url = s.url, shapes = listOf(open), path = path)
        assertEquals(2, db.replica!!.refresh().pending)
        assertEquals(listOf("ONE", "kept", "two"), titles(db))
        s.restart()
        db.replica!!.resume()
        eventually("the queue sent") { db.replica!!.refresh().pending == 0 }
        assertEquals(1, s.run("""get tasks where title = "kept"""").rows.size)
        assertEquals(1, s.run("""get tasks where title = "ONE"""").rows.size)
        eventually("the server's copies") { db.from("tasks").rows().all { it.long("id")!! < 1L shl 52 } }
        db.close()
    }

    /**
     * The Kotlin tab's "over HTTP" lines on languages.html, as written there but for the server's address,
     * and the read the home page's Kotlin session ends with.
     */
    @Test
    fun theDocsExampleOverHttp() = runBlocking {
        val s = server("docs")
        s.run("create collection if not exists docs (title text @text, year int @sorted)")
        s.run("""put docs {title: "Night at the oasis", year: 2024}""")

        val remote = Fennec.connect(s.url, token = "secret")
        remote.execute("put docs {title: \$1, year: \$2}", "Dunes", 2021)
        val recent = remote.from("docs").select("title", "year").where("year", ">=", 2020).order("year", "desc").limit(5).rows()
        assertEquals(listOf("Night at the oasis", "Dunes"), recent.map { it.string("title") })

        val rows = remote.query("get docs select title, year where year >= \$1 order year desc limit \$2", 2020, 5)
        assertEquals(listOf(2024, 2021), rows.map { it.int("year") })
        assertEquals(recent.map { it.string("title") }, rows.map { it.string("title") })
    }

    @Test
    fun connectRunsEveryQueryOnTheServer() = runBlocking {
        val s = server("connect")
        val db = Fennec.connect(s.url)
        val rows = db.from("tasks").where("status", "open").order("priority", "desc").rows()
        assertEquals(listOf("two", "one"), rows.map { it.string("title") })
        assertEquals(1L, db.from("tasks").insert(mapOf("key" to "z", "title" to "remote")))
        assertEquals(4L, db.from("tasks").count())
        val e = assertFailsWith<FennecException> { db.from("tasks").insert(mapOf("key" to "z", "title" to "again")) }
        assertEquals(FennecException.Code.DUPLICATE, e.code)
    }

    /**
     * The server keeps 64 KB of an answer with its key, and past them a note in its place: it was a write of no
     * rows and a batch of no results, nothing saying so.
     */
    @Test
    fun aWriteSentAgainWhoseAnswerWasNotKeptSaysThatItLanded() = runBlocking {
        val note = Regex("the first answer was \\d{6} bytes, more than is kept")
        val db = Fennec.connect(server("kept").url)
        db.run("create collection docs (n int, body text)")
        val docs = List(200) { mapOf("n" to it, "body" to "x".repeat(500)) }
        val stmts = listOf(Statement("put docs {n: -1}", emptyList()), Statement("put docs \$1 returning *", listOf(docs)))
        val first = db.batch(stmts, idempotencyKey = "load")
        assertEquals(listOf<Any?>(2, 200, false, null), listOf(first.results.size, first.results[1].rows.size, first.replayed, first.note))
        // A bulk load that never reads its answer goes on, told all the same.
        val again = db.batch(stmts, idempotencyKey = "load")
        assertEquals(listOf<Any?>(0, true, first.seq), listOf(again.results.size, again.replayed, again.seq))
        assertTrue(note.matches(again.note ?: ""), "$again")
        assertEquals(201L, db.from("docs").count())

        // Asked for rows, a statement has none to give: an error whose words and status say that the write landed.
        val words = "the write landed the first time, and its rows are not kept: "
        for ((what, write) in listOf<Pair<String, suspend (FennecRemote) -> Int>>(
            "run" to { it.run("set docs {n: 7} where true returning *").rows.size },
            "runBlocking" to { it.runBlocking("set docs {n: 8} where true returning *").rows.size },
            "the builder" to { it.from("docs").where("n", ">=", -1).updateReturning(mapOf("n" to 9)).size },
        )) {
            val keyed = db.withIdempotencyKey(what)
            assertEquals(201, write(keyed), what)
            val e = assertFailsWith<FennecException>(what) { write(keyed) }
            assertEquals(200, e.status, what)
            assertTrue(e.message!!.startsWith(words) && note.matches(e.message!!.removePrefix(words)), "$what: ${e.message}")
        }
        assertEquals(201L, db.from("docs").where("n", 9).count())
        // One whose answer was kept is answered as it was.
        repeat(2) {
            val r = db.runList("set docs {n: 1} where id = 1 returning n", emptyList(), idempotencyKey = "small")
            assertEquals(listOf<Long?>(1L), r.rows.map { it.long("n") })
        }
    }

    /** A batch lands whole or not at all, says which statement stopped it, and under an idempotency key lands once. */
    @Test
    fun connectBatchesAndKeysWrites() = runBlocking {
        val s = server("batch")
        val db = Fennec.connect(s.url)
        val tasks = db.from("tasks")
        val out = db.batch(
            listOf(
                tasks.toInsert(mapOf("key" to "d", "title" to "four")),
                tasks.where("key", "a").toUpdate(mapOf("priority" to 9), require = 1),
                tasks.where("priority", ">=", 5).order("priority").select("key").toFennecQL(),
            ),
        )
        assertEquals(3, out.results.size)
        assertEquals(1L, out.results[0].affected)
        assertEquals(listOf("b", "a"), out.results[2].rows.map { it.string("key") })
        assertTrue(out.seq != null && out.seq == db.seq && !out.replayed)

        val e = assertFailsWith<FennecException> {
            db.batch(
                listOf(
                    tasks.toInsert(mapOf("key" to "e", "title" to "five")),
                    tasks.where("key", "nobody").toDelete(require = 1, reason = "nobody there"),
                ),
            )
        }
        assertEquals(listOf<Any?>(FennecException.Code.UNMET, 412, 1, 0), listOf(e.code, e.status, e.at, e.completed))
        // The statement's own words, which stay put where `at` moves.
        assertEquals("nobody there", e.reason)
        assertEquals(4L, tasks.count())

        val keyed = db.withIdempotencyKey("batch-1")
        val stmts = listOf(tasks.toInsert(mapOf("key" to "f", "title" to "six")))
        assertEquals(false, keyed.batch(stmts).replayed)
        assertEquals(true, keyed.batch(stmts).replayed)
        assertEquals(5L, tasks.count())
        db.runList("""put tasks {key: "h"}""", emptyList(), idempotencyKey = "put-1")
        db.runList("""put tasks {key: "h"}""", emptyList(), idempotencyKey = "put-1")
        assertEquals(6L, tasks.count())
        val reused = assertFailsWith<FennecException> {
            db.runList("""put tasks {key: "i"}""", emptyList(), idempotencyKey = "put-1")
        }
        assertEquals(listOf<Any?>(422, null), listOf(reused.status, reused.at))
        // An empty key is refused, here or by the server, never sent as a write that may run twice; a NaN is
        // refused before a request is made, where `null` went in its place.
        assertFailsWith<IllegalArgumentException> { db.withIdempotencyKey("") }
        val bare = assertFailsWith<FennecException> {
            db.runList("""put tasks {key: "j"}""", emptyList(), idempotencyKey = "")
        }
        assertEquals(400, bare.status)
        assertTrue("an Idempotency-Key is 1 to 255 bytes" in bare.message!!, bare.message)
        for ((what, step) in listOf<Pair<String, suspend () -> Any?>>(
            "value" to { db.run("del tasks where priority != \$1", Double.NaN) },
            "priority" to { db.batch(listOf(Statement("put tasks \$1", listOf(mapOf("key" to "k", "priority" to Double.NaN))))) },
            "priority" to { tasks.where("priority", Double.NaN).delete() },
        )) {
            val e = assertFailsWith<FennecException> { step() }
            assertEquals(FennecException.Code.BUILDER, e.code)
            assertEquals("$what is NaN, a number JSON cannot carry -- did you mean 'null'?", e.message)
        }
        assertEquals(6L, tasks.count())
    }

    /**
     * A claim held at the server until a job comes ([FennecRemote.withWait]): taken once one is enqueued, ended on time with no row, and given up by cancelling its coroutine.
     *
     * A job is ready by an instant the test holds, not by now(): a lease of now() + a minute runs out whenever a minute passes between two claims, and an iOS simulator's run of the Swift twin once stalled 75 s between them, the second claim taking a job the first held. now() writes the leases still, every one of them past that instant.
     */
    @Test
    fun connectHoldsAClaimUntilAJobComes() = runBlocking {
        val s = server("held")
        s.run("create collection jobs (kind text, run_at timestamp @sorted, owner text)")
        val db = Fennec.connect(s.url)
        // Past every job's run_at (milliseconds since the epoch).
        val ready = 1000
        suspend fun claim(c: FennecRemote, owner: String) = c.from("jobs").where(Cond.raw("run_at <= ?", ready))
            .order("run_at").limit(1)
            .updateReturning(mapOf("owner" to owner, "run_at" to Computed.expr("now() + ?", 60000)), returning = listOf("kind"))
        val held = async(Dispatchers.Default) { claim(db.withWait(10_000), "w1") }
        delay(200)
        db.execute("put jobs {kind: \"mail\", run_at: 1}")
        assertEquals(listOf("mail"), withTimeout(5_000) { held.await() }.map { it.string("kind") })
        val began = System.nanoTime()
        assertTrue(claim(db.withWait(300), "w2").isEmpty())
        assertTrue(System.nanoTime() - began >= 290_000_000L)
        val given = async(Dispatchers.Default) { claim(db.withWait(10_000), "w3") }
        delay(100)
        val t = System.nanoTime()
        given.cancelAndJoin()
        assertTrue(System.nanoTime() - t < 2_000_000_000L, "a cancelled claim let go at once")
    }

    /**
     * A replica holds its shapes' rows, not its server's statements: a call
     * on its local database -- or a definition -- is refused in the engine's
     * words before anything of it runs or is queued, and the call goes to
     * the server through the HTTP client, what it wrote coming back through
     * the shape's stream.
     */
    @Test
    fun aSyncedDatabaseRunsNoNamedStatement() = runBlocking {
        val s = server("named")
        s.run("create statement close_task(\$key text) public as set tasks {status: 'closed'} where key = \$key")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("named"))
        db.replica!!.ready()
        // Offline, so nothing queued could have been sent before it is counted.
        offline(db)
        val words = "a synced database runs no named statement: `call`, `create statement` and `drop statement` go to the server through its HTTP client"
        val e = assertFailsWith<FennecException> { db.call("close_task", mapOf("key" to "a")) }
        assertEquals(FennecException.Code.QUERY, e.code)
        assertTrue(e.message!!.contains(words), e.message)
        assertTrue(assertFailsWith<FennecException> { db.callBlocking("close_task", mapOf("key" to "a")) }.message!!.contains(words))
        assertTrue(assertFailsWith<FennecException> { db.run("call close_task \$1", mapOf("key" to "a")) }.message!!.contains(words))
        assertTrue(assertFailsWith<FennecException> { db.execute("create statement mine() public as get tasks select key") }.message!!.contains(words))
        assertEquals(0, db.replica!!.refresh().pending)
        assertEquals(listOf("one", "two"), titles(db))
        db.replica!!.setOnline(true)

        // The server's own call, through the HTTP client.
        Fennec.connect(s.url).call("close_task", mapOf("key" to "a"))
        eventually("the call's write coming back through the stream") { titles(db) == listOf("two") }
        db.close()
    }

    /** `/query` answers `{"rows": [...], "facets": {...}}` when the query asked facets, the bare array otherwise. */
    @Test
    fun highlightsAndFacetsOverHttp() = runBlocking {
        val s = server("facets")
        s.run("create collection docs (body text @text, kind text)")
        s.run("""put docs [{body: "rust is fast", kind: "lang"}, {body: "go is simple", kind: "lang"}, {body: "rust never sleeps", kind: "song"}]""")
        val db = Fennec.connect(s.url)
        val marked = db.from("docs").select("body").highlight("body").match("body", "rust").rows()
        assertEquals(2, marked.size)
        for (r in marked) assertEquals(listOf(listOf(0L, 4L)), r["highlight(body)"])
        val a = db.from("docs").where("kind", "!=", "none").facet("kind", top = 1).limit(1).answer()
        assertEquals(1, a.rows.size)
        assertEquals(mapOf("kind" to listOf(FacetCount("lang", 2))), a.facets)
        assertEquals(3, db.from("tasks").rows().size)
        assertEquals(emptyMap(), db.from("tasks").answer().facets)
    }

    /**
     * The schemas' answer and a stream's refusal each go on past the
     * figure: given up there, the connection let go, as no answer naming it,
     * and asked again -- read whole, a body that never ended grew until the
     * app ran out of memory. A stub on loopback, port 0, writes each until
     * the replica lets it go; the figure is shortened.
     */
    @Test
    fun anAnswerPastTheFigureIsGivenUpAndAskedAgain() = runBlocking {
        val asked = java.util.concurrent.ConcurrentHashMap<String, java.util.concurrent.atomic.AtomicInteger>()
        val collections = """[{"name":"tasks","fields":[{"name":"key","type":"text","index":"unique","required":false},""" +
            """{"name":"title","type":"text","index":null,"required":false},{"name":"status","type":"text","index":"hash","required":false},""" +
            """{"name":"priority","type":"int","index":null,"required":false}]}]"""
        val stub = com.sun.net.httpserver.HttpServer.create(java.net.InetSocketAddress("127.0.0.1", 0), 0)
        stub.executor = java.util.concurrent.Executors.newCachedThreadPool()
        stub.createContext("/") { x ->
            val path = x.requestURI.path
            val n = asked.computeIfAbsent(path) { java.util.concurrent.atomic.AtomicInteger() }.incrementAndGet()
            if (path == "/collections" && n > 1) {
                val body = collections.encodeToByteArray()
                x.sendResponseHeaders(200, body.size.toLong())
                x.responseBody.use { it.write(body) }
                return@createContext
            }
            // A body of no length: written until the client lets go, or past 4 MiB.
            x.sendResponseHeaders(if (path == "/collections") 200 else 503, 0)
            val piece = ByteArray(16 * 1024) { 'x'.code.toByte() }
            runCatching { x.responseBody.use { out -> repeat(256) { out.write(piece); out.flush() } } }
            x.close()
        }
        stub.start()
        val most = answerMost
        answerMost = 64 * 1024
        try {
            val db = Fennec.sync(url = "http://127.0.0.1:${stub.address.port}", shapes = listOf(open), path = path("flood"))
            val said = Collections.synchronizedList(mutableListOf<String>())
            val watching = launch(Dispatchers.IO) { db.replica!!.status.collect { s -> s.error?.let { said.add(it.message) } } }
            eventually("each asked again") {
                (asked["/collections"]?.get() ?: 0) >= 2 && (asked["/tasks/changes"]?.get() ?: 0) >= 2
            }
            eventually("the figure named") { said.any { "an answer past 128 MiB" in it } }
            watching.cancelAndJoin()
            db.close()
        } finally {
            answerMost = most
            stub.stop(0)
        }
    }

    @Test
    fun statusFlowsAsAStateFlow()= runBlocking {
        val s = server("status")
        val db = Fennec.sync(url = s.url, shapes = listOf(open), path = path("status"))
        withTimeout(10_000) { db.replica!!.status.first { it.state == SyncStatus.State.ONLINE } }
        db.close()
    }
}
