package com.fennecdb

import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import java.io.File
import java.nio.file.Files
import java.util.Collections
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * A token as a connection's and a replica's requests carry it: without the
 * white space around it, as a file read whole ends in a line break, and
 * refused where it is given, never shown, where no request carries it.
 * `HttpURLConnection` threw such a token, all of it, a good one among them,
 * and a replica's on its own thread, which ends an Android app. Against a
 * scripted server ([Stub]) and a real one ([Server]).
 */
class TokenTest {
    private val control = "the token holds a line break or another control character, which no request can send"
    private val letter = "the token holds a letter outside ASCII, which HttpURLConnection cannot send"

    private fun shown(said: Any?): Boolean = said.toString().let { "s3c" in it || "r3t" in it }

    /** What `body` was refused with: MISUSE, in [words], nothing of the token in the whole trace. */
    private fun refused(words: String, body: () -> Unit) {
        val e = assertFailsWith<FennecException> { body() }
        assertEquals(FennecException.Code.MISUSE to words, e.code to e.message)
        assertTrue(!shown(e.stackTraceToString()), "the token shown: $e")
    }

    private fun path(name: String) = File(Files.createTempDirectory("fennecdb-kotlin-$name").toFile(), "app.fennec").path

    @Test
    fun theWhiteSpaceAroundATokenIsNoneOfIt() = runBlocking<Unit> {
        val plain = "Bearer s3cr3t"
        val carried = listOf(
            "s3cr3t" to plain, "s3cr3t\n" to plain, "s3cr3t\r\n" to plain, " \t\u000c s3cr3t \n\n" to plain,
            // White space inside is the token's own.
            "two\twords here" to "Bearer two\twords here",
            // None, as an empty one is none.
            "\n" to null, " \r\n" to null, "" to null, null to null,
        )
        Stub().use { s ->
            for ((token, want) in carried) {
                val before = s.seen.size
                val db = Fennec.connect(s.url, token)
                db.query("get t")
                db.withIdempotencyKey("k").batch(listOf(Statement("put t {n: 1}", emptyList())))
                db.setToken("another")
                db.setToken(token)
                db.runBlocking("get t")
                assertEquals(listOf(want, want, want), s.seen.drop(before).map { it.head["authorization"] }, "$token")
            }
        }
    }

    @Test
    fun aTokenNoRequestCarriesIsRefusedWhereItIsGivenAndNeverShown() = runBlocking<Unit> {
        Stub().use { s ->
            val held = Fennec.connect(s.url, "held")
            for ((token, words) in listOf(
                "s3cr3t\nof two lines" to control, "s3c\rr3t" to control, "s3c\u0000r3t" to control, "s3c\u001br3t" to control,
                "s3cr3t\u007f" to control, "s3cr3t-é" to letter, "s3cr3t-ş" to letter, "s3cr3t\u00a0" to letter,
            )) {
                refused(words) { Fennec.connect(s.url, token) }
                refused(words) { held.setToken(token) }
            }
            // Refused, the one held goes on.
            held.query("get t")
            assertEquals(listOf<String?>("Bearer held"), s.seen.map { it.head["authorization"] })
        }
    }

    @Test
    fun aReplicaReadsEachTokenItIsHandedSo() = runBlocking<Unit> {
        val s = Server("token-space", token = "s3cr3t")
        val shapes = listOf(Shape("tasks", where = mapOf("status" to "open"), key = "key"))
        try {
            refused(control) { runBlocking { Fennec.sync(s.url, "s3c\nr3t", shapes, path("token-bad")) } }
            val given = Fennec.sync(s.url, "s3cr3t\r\n", shapes, path("token-space"))
            given.replica!!.ready()
            assertEquals(3, given.replica!!.remote.query("get tasks").size)
            // The app's own: refused by a throw, the one held going on.
            refused(control) { given.replica!!.setToken("s3c\nr3t") }
            given.from("tasks").insert(mapOf("title" to "under the one held", "status" to "open"))
            given.replica!!.pushed()
            assertEquals(1, s.run("""get tasks where title = "under the one held"""").rows.size)
            given.close()

            // The provider's: one no request carries is an ask that failed,
            // told as one, and so is white space alone; asked again, the one
            // read whole from a file goes on.
            val hands = Collections.synchronizedList(mutableListOf("s3c\nr3t", " \n", "\ts3cr3t\n"))
            val db = Fennec.sync(s.url, shapes = shapes, path = path("token-provided")) { hands.removeAt(0) }
            for ((left, why) in listOf(2 to control, 1 to "it handed over no token")) {
                withTimeout(10_000) {
                    while (hands.size != left || db.replica!!.refresh().token?.stage != TokenWait.Stage.FAILED) delay(10)
                }
                val status = db.replica!!.status.value
                assertEquals("the token provider failed: $why", status.error?.message)
                assertTrue(!shown(status))
                db.replica!!.resume()
            }
            db.replica!!.ready()
            assertNull(db.replica!!.refresh().error)
            db.close()
        } finally {
            s.stop()
        }
    }
}
