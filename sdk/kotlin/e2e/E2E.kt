// Real end-to-end tests: a real helper and real microVMs. Without an argument
// all of them; else some of: smoke, corpus (Live.kt), first-use (FirstUse.kt).
//
// Opt-in: without NANOSB_E2E=1 they do not run. With it, a missing helper or
// image is a failure, never a skip. NANOSB_TEST_IMAGE sets the image.
//
//   NANOSB_E2E=1 sdk/kotlin/gradlew -p sdk/kotlin --no-daemon e2e --args="smoke"

package nanosandbox.kt

import nanosandbox.Json
import nanosandbox.LiveSupport
import nanosandbox.ManagedRuntime
import nanosandbox.SandboxBuilder
import kotlin.system.exitProcess

private val SUITES: Map<String, () -> List<String>> = linkedMapOf(
    "smoke" to { report("smoke", ::liveSmoke) },
    "corpus" to ::liveCorpus,
    "first-use" to { report("first-use") { LiveSupport.firstUse("nanosandbox.kt.FirstUse") } },
)

fun main(args: Array<String>) {
    if (!LiveSupport.ENABLED) {
        println("SKIP: ${LiveSupport.WHY_NOT}")
        return
    }
    val failed = args.ifEmpty { SUITES.keys.toTypedArray() }.flatMap { name ->
        (SUITES[name] ?: error("no suite $name, only ${SUITES.keys}"))()
    }
    println(if (failed.isEmpty()) "all passed" else "FAILED: ${failed.joinToString()}")
    exitProcess(if (failed.isEmpty()) 0 else 1)
}

private fun report(name: String, test: () -> Unit): List<String> =
    try {
        test()
        println("PASS $name")
        emptyList()
    } catch (problem: Throwable) {
        println("FAIL $name: ${problem.stackTraceToString()}")
        listOf(name)
    }

/**
 * Most verbs once, through `ManagedRuntime`. The exact checks are in the live
 * corpus.
 */
private fun liveSmoke() {
    LiveSupport.helperBin()
    val name = "ktsmoke" + ProcessHandle.current().pid()
    ManagedRuntime.start().use { rt ->
        try {
            LiveSupport.limited("the smoke test", 180) { smoke(rt, name) }
        } catch (problem: Throwable) {
            throw AssertionError("$problem${LiveSupport.boxLogs(listOf(name))}", problem)
        } finally {
            LiveSupport.cleanUp(rt.socket.toString(), name)
        }
    }
}

private fun smoke(rt: ManagedRuntime, name: String) {
    val client = KotlinClient.connect(rt.socket.toString())
    check(client.capabilities().isNotEmpty()) { "no capabilities" }

    val spec = SandboxBuilder(LiveSupport.IMAGE).withName(name).withResources(1, 256).build()
    val box = client.create(spec)
    check(box.state() == "running") { "state ${box.state()}" }
    check(client.get(name).getStr("name") == name)

    val out = box.exec("echo", arrayOf("hello-from-live"))
    check(out.getInt("exit_code") == 0L)
    check(out.getStr("stdout").trim() == "hello-from-live")

    box.fsWrite("/tmp/live-conformance", "written-by-live".toByteArray(), false)
    check(box.fsReadToString("/tmp/live-conformance") == "written-by-live")
    check(box.fsExists("/tmp/live-conformance"))
    box.fsMkdir("/tmp/live-conformance-dir", true)
    val stat = box.fsStat("/tmp/live-conformance-dir")
    val inner: Json = if (stat.has("stat")) stat.get("stat") else stat
    check(inner.getBool("is_dir"))

    check(box.logs(10).isNotEmpty())
    check(box.metrics().getInt("disk_used_bytes") > 0)
    check(client.list(true).any { it.getStr("name") == name })

    val streamOut = StringBuilder()
    val req = KtJson.obj()
    req.set("command", KtJson.str("echo"))
    val args = KtJson.arr()
    args.add(KtJson.str("hello-stream"))
    req.set("args", args)
    val code = box.execStream(req) { ev -> if (ev.getStr("event") == "stdout") streamOut.append(ev.getStr("data")) }
    check(code == 0) { "exec_stream code $code" }
    check(streamOut.toString().trim() == "hello-stream") { "stream out $streamOut" }

    val sh = box.shell("echo hello-shell")
    check(sh.getInt("exit_code") == 0L) { "shell exit" }
    check(sh.getStr("stdout").trim() == "hello-shell") { "shell out ${sh.getStr("stdout")}" }

    val session = box.attachSession()
    session.close()

    box.secretSet("LIVE_TOKEN", "s3cr3t")
    val secrets = box.secretList()
    check(secrets.any { it.getStr("key") == "LIVE_TOKEN" })
    check(secrets.all { !it.has("value") || it.get("value").isNull() || it.getStr("value").isEmpty() })
    box.secretRemove("LIVE_TOKEN")

    box.pause()
    check(box.state() == "running")
    box.resume()
    check(box.exec("echo", arrayOf("after-resume")).getStr("stdout").trim() == "after-resume")

    val vol = "$name-vol"
    box.volumeCreate(vol, rt.dir.resolve("vol-data").toString())
    check(box.volumeList().any { it.getStr("name") == vol })
    box.volumeRemove(vol)

    val snap = box.snapshotCreate(null)
    val snapId = snap.getStr("id")
    check(client.snapshots().any { it.getStr("id") == snapId })
    box.snapshotRestore(snapId, "$name-restored")
    box.snapshotRemove(snapId)
    client.sandbox("$name-restored").remove(true)

    box.stop(true)
    client.sandbox(name).remove(true)
    check(client.list(true).none { it.getStr("name") == name })
}
