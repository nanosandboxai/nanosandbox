// Smoke test for the Kotlin SDK facade.
//
// Exercises the KtJson shim (round-trip) and the KotlinClient facade against a
// scripted fake helper (hello handshake, exec, kill, restart, wait,
// get-missing; volumes of the host and shared volumes):
//   * macOS/Linux: an in-process NDJSON helper on a temp Unix socket, and the
//     same script served by the nanosb-conformance harness when it is built;
//   * Windows: Java has no named-pipe server API, so the script is served by
//     the harness (NANOSB_CONFORMANCE_BIN, default target\debug\
//     nanosb-conformance.exe), which listens on a named pipe; the harness is
//     required there.
// With NANOSB_HELPER_SOCKET set it also checks a running helper (hello_ok
// protocol, "lifecycle", list) and prints first- vs second-connect latency.
// Exits non-zero on any failed assertion.
//
// Usage: sdk/kotlin/gradlew -p sdk/kotlin smokeTest

package nanosandbox.kt

import nanosandbox.Connection
import nanosandbox.Json
import nanosandbox.NanosbError
import nanosandbox.SandboxBuilder
import nanosandbox.VolumeBuilder
import nanosandbox.WindowsPipe
import java.io.IOException
import java.net.StandardProtocolFamily
import java.net.UnixDomainSocketAddress
import java.nio.ByteBuffer
import java.nio.channels.ServerSocketChannel
import java.nio.channels.SocketChannel
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.nio.file.Path
import java.util.Collections
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.time.Duration.Companion.seconds

private var failures = 0

private fun check(cond: Boolean, msg: String) {
    if (!cond) {
        failures++
        println("FAIL: $msg")
    }
}

private fun readLine(ch: SocketChannel): String {
    val sb = StringBuilder()
    val buf = ByteBuffer.allocate(1)
    while (true) {
        buf.clear()
        val n = ch.read(buf)
        if (n < 0) {
            throw IOException("eof")
        }
        val c = buf.get(0).toInt().toChar()
        if (c == '\n') {
            return sb.toString()
        }
        sb.append(c)
    }
}

private fun writeLine(ch: SocketChannel, line: String) {
    val buf = ByteBuffer.wrap((line + "\n").toByteArray(StandardCharsets.UTF_8))
    while (buf.hasRemaining()) {
        ch.write(buf)
    }
}

/** A Unix socket listener on [sock], bound and listening on return. */
private fun listenUnix(sock: Path): ServerSocketChannel {
    val listener = ServerSocketChannel.open(StandardProtocolFamily.UNIX)
    try {
        listener.bind(UnixDomainSocketAddress.of(sock))
    } catch (e: IOException) {
        listener.close()
        throw e
    }
    return listener
}

/** Text longer than one read: whatever a read's size, one of the two halves
 *  has a two-byte character across its end. */
private val LONG_TEXT = "\u00e9".repeat(12 * 1024) + "a" + "\u00e9".repeat(12 * 1024)

/** A tiny scripted NDJSON helper: hello, exec, get-missing. */
private fun serveFakeHelper(listener: ServerSocketChannel) {
    try {
        try {
            while (true) {
                val ch = listener.accept()
                try {
                    readLine(ch) // hello handshake on every connection
                    writeLine(ch, "{\"type\":\"hello_ok\",\"protocol\":\"1.0.0\","
                            + "\"helper_version\":\"test\",\"capabilities\":[\"lifecycle\",\"exec\",\"fs\"]}")
                    while (true) {
                        val reqLine = try {
                            readLine(ch)
                        } catch (e: IOException) {
                            break
                        }
                        val req = KtJson.parse(reqLine)
                        val type = req.getStr("type")
                        if (type == "exec") {
                            writeLine(ch, "{\"type\":\"exec_result\",\"exit_code\":0,"
                                    + "\"stdout\":\"hi\\n\",\"stderr\":\"\",\"duration_ms\":1}")
                        } else if (type == "wait") {
                            writeLine(ch, "{\"type\":\"wait_result\",\"exit_code\":0,"
                                    + "\"exited_at_ms\":123,\"state\":\"stopped\"}")
                        } else if (type == "kill" || type == "restart") {
                            writeLine(ch, "{\"type\":\"ok\"}")
                        } else if (type == "fs_read_to_string") {
                            writeLine(ch, "{\"type\":\"fs_content\",\"content\":\"$LONG_TEXT\"}")
                        } else if (type == "attach") {
                            writeLine(ch, "{\"type\":\"ok\",\"version\":\"1\"}")
                            writeLine(ch, "{\"type\":\"guest\",\"event\":\"stdout\",\"data\":\"one\"}")
                        } else if (type == "attach_input") {
                            // Output can come before the ack.
                            writeLine(ch, "{\"type\":\"guest\",\"event\":\"stdout\",\"data\":\"two\"}")
                            writeLine(ch, "{\"type\":\"ok\",\"version\":\"1\"}")
                        } else if (type == "attach_resize") {
                            writeLine(ch, "{\"type\":\"guest\",\"event\":\"stdout\",\"data\":\"three\"}")
                            writeLine(ch, "{\"type\":\"ok\",\"version\":\"1\"}")
                            writeLine(ch, "{\"type\":\"guest\",\"event\":\"exit\",\"code\":0}")
                        } else if (type == "get") {
                            writeLine(ch, "{\"type\":\"error\",\"code\":\"not_found\","
                                    + "\"message\":\"sandbox `missing` does not exist\"}")
                        } else {
                            throw IOException("unexpected request type $type")
                        }
                    }
                } finally {
                    ch.close()
                }
            }
        } finally {
            listener.close()
        }
    } catch (e: IOException) {
        // the test closes the listener when it is done
    }
}

/** The fake helper's script for the nanosb-conformance harness. */
private val SMOKE_SCENARIO = """
{"id": "kotlin_smoke", "capabilities": ["lifecycle", "exec", "restart", "wait", "fs"], "steps": [
  {"expect": {"type": "exec", "name": "box", "command": "echo", "args": ["hi"]},
   "respond": {"type": "exec_result", "exit_code": 0, "stdout": "hi\n", "stderr": "", "duration_ms": 1}},
  {"expect": {"type": "kill", "name": "box", "signal": 9}, "respond": {"type": "ok"}},
  {"expect": {"type": "restart", "name": "box"}, "respond": {"type": "ok"}},
  {"expect": {"type": "wait", "name": "box", "timeout_secs": 5},
   "respond": {"type": "wait_result", "exit_code": 0, "exited_at_ms": 123, "state": "stopped"}},
  {"expect": {"type": "wait", "name": "box", "timeout_secs": 5},
   "respond": {"type": "wait_result", "exit_code": 0, "exited_at_ms": 123, "state": "stopped"}},
  {"expect": {"type": "fs_read_to_string", "name": "box", "path": "/tmp/a"},
   "respond": {"type": "fs_content", "content": "$LONG_TEXT"}},
  {"expect": {"type": "attach", "name": "box"},
   "respond": [{"type": "ok", "version": "1"}, {"type": "guest", "event": "stdout", "data": "one"}]},
  {"expect": {"type": "attach_input", "data": "x"},
   "respond": [{"type": "guest", "event": "stdout", "data": "two"}, {"type": "ok", "version": "1"}]},
  {"expect": {"type": "attach_resize", "cols": 80, "rows": 24},
   "respond": [{"type": "guest", "event": "stdout", "data": "three"}, {"type": "ok", "version": "1"},
               {"type": "guest", "event": "exit", "code": 0}]},
  {"expect": {"type": "get", "name": "missing"},
   "respond": {"type": "error", "code": "not_found", "message": "sandbox `missing` does not exist"}}
]}
"""

/** Each `expect` is the whole request, in the order the SDK writes its fields. */
private const val VOLUMES_SCENARIO = """
{"id": "kotlin_shared_volumes", "capabilities": ["lifecycle", "volumes", "shared_volumes"], "steps": [
  {"expect": {"type": "volume_create",
              "volume": {"name": "home", "quota_bytes": 1073741824, "managed": true}},
   "respond": {"type": "volume", "name": "home", "used_bytes": 0, "managed": true}},
  {"expect": {"type": "create", "spec": {"image": "alpine:latest", "name": "box", "mounts": [
              {"volume": "home", "guest_path": "/home/developer", "readonly": false},
              {"volume": "data", "guest_path": "/data", "readonly": true}]}},
   "respond": {"type": "ok", "version": "1.0.0"}},
  {"expect": {"type": "volume_list"},
   "respond": {"type": "volumes", "volumes": [{"name": "home", "used_bytes": 0, "managed": true}]}},
  {"expect": {"type": "volume_get", "volume": "home"},
   "respond": {"type": "volume", "name": "home", "used_bytes": 0, "managed": true}},
  {"expect": {"type": "volume_checkpoint", "volume": "home"},
   "respond": {"type": "volume_checkpoint", "id": "v2", "volume": "home", "created_at_ms": 2000,
               "reason": "manual", "disk_bytes": 64}},
  {"expect": {"type": "volume_checkpoints", "volume": "home"},
   "respond": {"type": "volume_checkpoints", "checkpoints": [
     {"id": "v2", "volume": "home", "created_at_ms": 2000, "reason": "manual", "disk_bytes": 64},
     {"id": "v1", "volume": "home", "created_at_ms": 1000, "reason": "stop", "disk_bytes": 64}]}},
  {"expect": {"type": "volume_restore", "volume": "home", "checkpoint": "v1"},
   "respond": {"type": "error", "code": "invalid_state", "message": "volume 'home' is in use"}},
  {"expect": {"type": "volume_restore", "volume": "home", "checkpoint": "v1"},
   "respond": {"type": "volume", "name": "home", "used_bytes": 0, "managed": true}},
  {"expect": {"type": "volume_copy", "volume": "home", "new_name": "home 2"},
   "respond": {"type": "volume", "name": "home 2", "used_bytes": 0, "managed": true}},
  {"expect": {"type": "volume_remove", "volume": "home 2"}, "respond": {"type": "ok", "version": "1.0.0"}}
]}
"""

/** Records the request of each connection and answers with the next step's `respond`. */
private fun serveVolumes(listener: ServerSocketChannel, steps: List<Json>, requests: MutableList<String>) {
    try {
        while (true) {
            listener.accept().use { ch ->
                readLine(ch) // hello
                writeLine(ch, "{\"type\":\"hello_ok\",\"protocol\":\"1.1.0\",\"helper_version\":\"test\","
                        + "\"capabilities\":[\"shared_volumes\",\"some_future_cap\"]}")
                val request = try {
                    readLine(ch)
                } catch (e: IOException) {
                    null // connect() only shakes hands
                }
                if (request != null) {
                    requests.add(request)
                    writeLine(ch, steps[requests.size - 1].get("respond").stringify())
                }
            }
        }
    } catch (e: IOException) {
        // the test closes the listener when it is done
    }
}

/** The volume calls of [VOLUMES_SCENARIO], through the facade and the Java SDK's builders. */
private fun volumeChecks(endpoint: String, label: String) {
    val client = KotlinClient.connect(endpoint)
    check(client.supports("shared_volumes"), "$label: supports shared_volumes")

    val created = client.volumeCreate(VolumeBuilder.shared("home", 1L shl 30).build())
    check(created.getStr("name") == "home" && created.getBool("managed"), "$label: volumeCreate")
    client.create(SandboxBuilder("alpine:latest").withName("box")
        .withVolume("home", "/home/developer")
        .withVolume("data", "/data", true)
        .build())
    check(client.volumeList().map { it.getStr("name") } == listOf("home"), "$label: volumeList")
    check(client.volumeGet("home").getStr("name") == "home", "$label: volumeGet")
    check(client.volumeCheckpoint("home").getStr("id") == "v2", "$label: volumeCheckpoint")
    check(client.volumeCheckpoints("home").map { it.getStr("id") } == listOf("v2", "v1"),
        "$label: volumeCheckpoints, newest first")

    var errCode = ""
    try {
        client.volumeRestore("home", "v1")
    } catch (e: NanosbError) {
        errCode = e.code()
    }
    check(errCode == "invalid_state", "$label: volumeRestore in use -> invalid_state")
    check(client.volumeRestore("home", "v1").getStr("name") == "home", "$label: volumeRestore")
    check(client.volumeCopy("home", "home 2").getStr("name") == "home 2", "$label: volumeCopy")
    client.volumeRemove("home 2")
}

/** The facade calls every fake helper must answer. */
private fun facadeChecks(endpoint: String, label: String) {
    val client = KotlinClient.connect(endpoint)
    check(client.supports("lifecycle"), "$label: supports lifecycle")
    check(client.supports("exec"), "$label: supports exec")
    check(!client.supports("metrics"), "$label: does not support metrics")
    check(client.protocolVersion() == "1.0.0" || client.protocolVersion() == "1.1.0",
        "$label: protocol ${client.protocolVersion()}")

    val result = client.sandbox("box").exec("echo", arrayOf("hi"))
    check(result.getInt("exit_code") == 0L, "$label: exec exit code")
    check(result.getStr("stdout") == "hi\n", "$label: exec stdout")

    val box = client.sandbox("box")
    box.killWith(9)
    box.restart()
    val wr = box.wait(5.seconds)
    check(wr.exitCode == 0, "$label: wait exit code")
    check(wr.exitedAtMs == 123L, "$label: wait exitedAtMs")
    check(wr.state == "stopped", "$label: wait state")
    check(box.waitUntilStopped(5.seconds) == "stopped", "$label: waitUntilStopped state")

    // A character split between two reads is kept.
    check(box.fsReadToString("/tmp/a") == LONG_TEXT, "$label: long non-ASCII text")

    // Console output that comes before an ack is kept, in order.
    val session = box.attachSession()
    try {
        session.sendInput("x")
        session.resize(80, 24)
        val out = ArrayList<String?>()
        repeat(4) { out.add(session.readEvents().getStr("data")) }
        check(out == listOf("one", "two", "three", null), "$label: attach output $out")
        check(session.readEvents().isNull(), "$label: attach stays at its end")
    } finally {
        session.close()
    }

    var errCode = ""
    try {
        client.get("missing")
    } catch (e: NanosbError) {
        errCode = e.code()
    }
    check(errCode == "not_found", "$label: get missing -> not_found")
}

/** The harness binary, or null when it is not built. */
private fun findHarness(): String? {
    val env = System.getenv("NANOSB_CONFORMANCE_BIN")
    val candidate = if (!env.isNullOrEmpty()) {
        env
    } else if (WindowsPipe.isWindows()) {
        "target\\debug\\nanosb-conformance.exe"
    } else {
        "target/debug/nanosb-conformance"
    }
    return if (Files.exists(Path.of(candidate))) candidate else null
}

/** Serves [script] with the harness and runs [checks] against it. */
private fun harnessChecks(bin: String, script: String, checks: (String, String) -> Unit) {
    val scenario = Files.createTempFile("nanosb-kotlin-smoke", ".json")
    Files.writeString(scenario, script)
    val proc = ProcessBuilder(bin, "serve", "--scenario", scenario.toString())
        .redirectError(ProcessBuilder.Redirect.INHERIT)
        .start()
    var endpoint: String? = null
    try {
        val lines = LinkedBlockingQueue<String>()
        val reader = Thread {
            try {
                proc.inputStream.bufferedReader(StandardCharsets.UTF_8).forEachLine { lines.add(it) }
            } catch (e: IOException) {
                // process died
            }
        }
        reader.isDaemon = true
        reader.start()
        val ready = lines.poll(15, TimeUnit.SECONDS)
        if (ready == null || !ready.startsWith("READY ")) {
            check(false, "harness did not print READY: $ready")
            return
        }
        endpoint = ready.removePrefix("READY ").trim()
        checks(endpoint, "harness")
    } finally {
        proc.destroy()
        proc.waitFor(5, TimeUnit.SECONDS)
        // A terminated harness cannot remove its endpoint file (Windows).
        endpoint?.let { Files.deleteIfExists(Path.of(it)) }
        Files.deleteIfExists(scenario)
    }
}

/** NANOSB_HELPER_SOCKET: hello + list against a running helper, with latencies. */
private fun helperEndpointChecks(endpoint: String) {
    val want = System.getenv("NANOSB_HELPER_PROTOCOL") ?: "1.1.0"
    val t0 = System.nanoTime()
    val conn = Connection(endpoint)
    try {
        conn.open()
        val first = System.nanoTime() - t0
        check(conn.hello().getStr("type") == "hello_ok", "helper: hello_ok")
        check(conn.protocol() == "1.0.0" || conn.protocol() == "1.1.0", "helper: protocol ${conn.protocol()}")
        check(conn.protocol() == want, "helper: protocol ${conn.protocol()}, want $want")
        check(conn.capabilities().contains("lifecycle"), "helper: lifecycle capability")
        val t1 = System.nanoTime()
        val client = KotlinClient.connect(endpoint)
        val second = System.nanoTime() - t1
        val boxes = client.list(false)
        println(String.format(
            "helper at %s: protocol %s, first connect %.1f ms, second connect %.1f ms, %d sandbox(es)",
            endpoint, client.protocolVersion(), first / 1e6, second / 1e6, boxes.size))
    } finally {
        conn.close()
    }
}

fun main(args: Array<String>) {
    // 1. KtJson round-trip (the shim the facade relies on).
    val doc = KtJson.parse(
        "{\"name\":\"box\",\"state\":\"running\",\"pid\":4242,"
            + "\"cpu\":12.5,\"ok\":true,\"none\":null}")
    check(doc.getStr("name") == "box", "json name")
    check(doc.getStr("state") == "running", "json state")
    check(doc.getInt("pid") == 4242L, "json pid")
    check(doc.get("cpu").asNumber() == 12.5, "json cpu")
    check(doc.getBool("ok"), "json ok")
    check(doc.get("none").isNull(), "json null")
    check(!doc.has("missing"), "json missing key")
    val reparsed = KtJson.parse(doc.stringify())
    check(reparsed.getStr("name") == "box", "json round-trip name")
    check(reparsed.getInt("pid") == 4242L, "json round-trip pid")

    // 2. Facade against an in-process fake helper on a temp Unix socket
    //    (macOS/Linux; on Windows the SDK dials named pipes, served below).
    if (!WindowsPipe.isWindows()) {
        val sock = Files.createTempFile("nanosb-kotlin-test", ".sock")
        Files.delete(sock) // the listener binds the path itself
        // Bound (and listening) before the server thread starts, so the
        // client's dial can never beat the listener.
        val listener = listenUnix(sock)
        val server = Executors.newSingleThreadExecutor()
        try {
            server.submit { serveFakeHelper(listener) }
            facadeChecks(sock.toString(), "in-process")
        } finally {
            server.shutdownNow()
            listener.close()
            Files.deleteIfExists(sock)
        }

        val steps = KtJson.parse(VOLUMES_SCENARIO).getArr("steps")
        val requests = Collections.synchronizedList(ArrayList<String>())
        val volumesListener = listenUnix(sock)
        val volumesServer = Executors.newSingleThreadExecutor()
        try {
            volumesServer.submit { serveVolumes(volumesListener, steps, requests) }
            volumeChecks(sock.toString(), "in-process")
        } finally {
            volumesServer.shutdownNow()
            volumesListener.close()
            Files.deleteIfExists(sock)
        }
        val expected = steps.map { it.get("expect").stringify() }
        check(requests == expected, "volume requests: expected $expected, got $requests")
    }

    // 3. The same script served by the nanosb-conformance harness (a named
    //    pipe on Windows, where it is required).
    val harness = findHarness()
    if (harness != null) {
        harnessChecks(harness, SMOKE_SCENARIO, ::facadeChecks)
        harnessChecks(harness, VOLUMES_SCENARIO, ::volumeChecks)
    } else if (WindowsPipe.isWindows()) {
        check(false, "nanosb-conformance not found (set NANOSB_CONFORMANCE_BIN)")
    } else {
        println("note: nanosb-conformance not built; harness checks not run")
    }

    // 4. A running helper, when NANOSB_HELPER_SOCKET names one.
    val helper = System.getenv("NANOSB_HELPER_SOCKET")
    if (!helper.isNullOrEmpty()) {
        helperEndpointChecks(helper)
    }

    if (failures > 0) {
        println("$failures test(s) failed")
        System.exit(1)
    }
    println("all tests passed")
}
