// The shared live corpus (sdk/conformance/live/*.json) through the Kotlin SDK's
// own methods. What it shares with the Java SDK's tests (the helper, the
// limits, the reading of a case) is LiveSupport.java there; the format of a
// case is in sdk/conformance/README.md, "The live corpus".

package nanosandbox.kt

import nanosandbox.Json
import nanosandbox.LiveSupport
import nanosandbox.LiveSupport.digest
import nanosandbox.LiveSupport.logLines
import nanosandbox.LiveSupport.pick
import nanosandbox.LiveSupport.resultOf
import java.nio.file.Files
import kotlin.time.Duration.Companion.seconds

/**
 * Every step this SDK can do. One that is not here must be `missing` for this
 * language in live-methods.json.
 */
private class LiveOps(private val client: () -> KotlinClient, private val run: () -> LiveSupport.Case) {
    private val console = StringBuilder()
    var session: KotlinAttachSession? = null
        private set

    private fun ask(call: (KotlinSandbox, Json) -> Json?) =
        LiveSupport.Op { step -> call(client().sandbox(step.getStr("box")), step) }

    /** A step that answers nothing. */
    private fun done(call: (KotlinSandbox, Json) -> Unit) = ask { box, step ->
        call(box, step)
        null
    }

    private fun Json.int(key: String) = getInt(key).toInt()

    private fun seconds(step: Json) = step.getInt("timeout").seconds

    private fun obj(vararg fields: Pair<String, Json>) =
        KtJson.obj().also { fields.forEach { (key, value) -> it.set(key, value) } }

    val ops: Map<String, LiveSupport.Op> = mapOf(
        "create" to done { _, s ->
            run().names.add(s.getStr("box"))
            val spec = LiveSupport.spec(s.getStr("box"))
            s.get("spec").asObject().forEach { (key, value) -> spec.set(key, value) }
            client().create(spec)
        },
        "state" to ask { box, _ -> KtJson.str(box.state()) },
        "get" to ask { _, s -> LiveSupport.get(s) { client().get(s.getStr("box")) } },
        "list" to LiveSupport.Op { run().states(client().list(true)) },
        "start" to done { box, _ -> box.start() },
        "stop" to done { box, s -> box.stop(s.getBool("force")) },
        "restart" to done { box, _ -> box.restart() },
        "pause" to done { box, _ -> box.pause() },
        "resume" to done { box, _ -> box.resume() },
        "kill_with" to done { box, s -> box.killWith(s.int("signal")) },
        "wait" to ask { box, s ->
            val res = box.wait(seconds(s))
            obj("exit_code" to KtJson.num(res.exitCode.toDouble()), "state" to KtJson.str(res.state))
        },
        "wait_until_stopped" to done { box, s -> box.waitUntilStopped(seconds(s)) },
        "remove" to done { box, s -> box.remove(s.getBool("force")) },

        "exec" to ask { box, s ->
            val args = s.getArr("args").map { it.asString() }.toTypedArray()
            resultOf(box.exec(s.getStr("command"), args), s)
        },
        "exec_with" to ask { box, s -> resultOf(box.execWith(s.get("request")), s) },
        "shell" to ask { box, s -> resultOf(box.shell(s.getStr("script")), s) },
        "exec_stream" to ask { box, s ->
            val got = mapOf("stdout" to StringBuilder(), "stderr" to StringBuilder())
            val code = box.execStream(pick(s, "command", "args")) { event ->
                got[event.getStr("event")]?.let {
                    it.append(event.getStr("data"))
                    run().collect(s, event.getStr("data"))
                }
            }
            resultOf(code.toLong(), got["stdout"].toString(), got["stderr"].toString(), s)
        },

        "attach" to done { box, _ -> session = box.attachSession() },
        "attach_input" to done { _, s -> session!!.sendInput(s.getStr("data")) },
        "attach_resize" to done { _, s -> session!!.resize(s.int("cols"), s.int("rows")) },
        "attach_read" to done { _, s ->
            while (s.getStr("until") !in console) {
                val event = session!!.readEvents()
                check(!event.isNull) { "the console ended: $console" }
                console.append(event.getStr("data") ?: "")
            }
        },
        "attach_end" to done { _, _ ->
            while (!session!!.readEvents().isNull) {
                // the rest of the output
            }
        },

        "fs_read" to ask { box, s -> digest(box.fsRead(s.getStr("path"))) },
        "fs_read_to_string" to ask { box, s ->
            val text = box.fsReadToString(s.getStr("path"))
            if (s.getBool("digest")) digest(text) else KtJson.str(text)
        },
        "fs_write" to done { box, s ->
            val data = LiveSupport.data(s)
            val size = if (s.has("pieces")) s.int("pieces") else data.size
            for (at in data.indices step size) {
                val piece = data.copyOfRange(at, minOf(at + size, data.size))
                box.fsWrite(s.getStr("path"), piece, s.getBool("append") || at > 0)
            }
        },
        "fs_list" to ask { box, s ->
            obj(*box.fsList(s.getStr("path")).map {
                it.getStr("name") to if (it.getBool("is_dir")) KtJson.str("dir") else it.get("size")
            }.toTypedArray())
        },
        "fs_stat" to ask { box, s -> pick(box.fsStat(s.getStr("path")), "is_dir", "size") },
        "fs_exists" to ask { box, s -> KtJson.bool(box.fsExists(s.getStr("path"))) },
        "fs_mkdir" to done { box, s -> box.fsMkdir(s.getStr("path"), s.getBool("recursive")) },
        "fs_remove" to done { box, s -> box.fsRemove(s.getStr("path")) },
        "fs_remove_dir" to done { box, s -> box.fsRemoveDir(s.getStr("path"), s.getBool("recursive")) },
        "fs_copy" to done { box, s -> box.fsCopy(s.getStr("from"), s.getStr("to")) },
        "fs_rename" to done { box, s -> box.fsRename(s.getStr("from"), s.getStr("to")) },
        "fs_copy_from_host" to done { box, s -> box.fsCopyFromHost(s.getStr("host_path"), s.getStr("path")) },
        "fs_copy_to_host" to done { box, s -> box.fsCopyToHost(s.getStr("path"), s.getStr("host_path")) },

        "logs" to ask { box, s -> logLines(box.logs(s.int("tail")), s) },
        "logs_follow" to ask { box, s ->
            val got = KtJson.arr()
            box.logsFollowWith({ line ->
                if (line.getStr("data").startsWith(s.getStr("prefix"))) {
                    got.add(line.get("data"))
                    run().collect(s, line.getStr("data") + "\n")
                }
            }, 0, -1, null)
            got
        },
        "metrics" to ask { box, _ -> pick(box.metrics(), "cpus", "memory_total_bytes") },

        "volume_create" to done { box, s ->
            val volume = box.volumeCreate(s.getStr("volume"), null)
            s.getStr("save")?.let { run().vars[it] = volume.getStr("dir") }
        },
        "volume_list" to ask { box, _ -> run().ours(box.volumeList(), "name") },
        "volume_get" to ask { box, s -> box.volumeGet(s.getStr("volume")).get("name") },
        "volume_remove" to done { box, s -> box.volumeRemove(s.getStr("volume")) },
        "secret_set" to done { box, s -> box.secretSet(s.getStr("key"), s.getStr("value")) },
        "secret_list" to ask { box, _ ->
            obj(*box.secretList().map { it.getStr("key") to KtJson.str(it.getStr("value") ?: "") }.toTypedArray())
        },
        "secret_remove" to done { box, s -> box.secretRemove(s.getStr("key")) },
        "snapshot_create" to ask { box, s -> box.snapshotCreate(s.getStr("snapshot")).get("id") },
        "snapshots" to LiveSupport.Op { run().ours(client().snapshots(), "id") },
        "snapshot_restore" to done { box, s ->
            run().names.add(s.getStr("to"))
            box.snapshotRestore(s.getStr("snapshot"), s.getStr("to"))
        },
        "snapshot_remove" to done { box, s -> box.snapshotRemove(s.getStr("snapshot")) },
    )
}

private fun runCase(name: String, prefix: String, helper: LiveSupport.Helper) {
    val folder = Files.createTempDirectory("nsb-live-")
    try {
        val client = LiveSupport.limited("connect", 30) { KotlinClient.connect(helper.socket) }
        val case = LiveSupport.Case(name, prefix, folder)
        val ops = LiveOps({ client }, { case })
        case.atEnd.add { ops.session?.close() }
        case.run(ops.ops)
    } finally {
        LiveSupport.cleanUp(helper.socket, prefix)
        LiveSupport.deleteTree(folder)
    }
}

/** Runs every case; the failures. */
fun liveCorpus(): List<String> {
    val failed = mutableListOf<String>()
    val prefix = "kt" + ProcessHandle.current().pid()
    val known = LiveOps({ error("no client") }, { error("no case") }).ops.keys + LiveSupport.Case.OWN
    val missing = sortedSetOf<String>()
    LiveSupport.Helper().use { helper ->
        for (name in LiveSupport.cases()) {
            val ops = LiveSupport.missingFor(name, known)
            if (ops.isNotEmpty()) {
                println("MISSING $name: this SDK has no ${ops.joinToString()}")
                missing += ops
                continue
            }
            val start = System.nanoTime()
            val problem = runCatching { runCase(name, prefix, helper) }.exceptionOrNull()
            val took = "%.1f s".format((System.nanoTime() - start) / 1e9)
            if (problem == null) {
                println("PASS $name ($took)")
            } else {
                println("FAIL $name ($took): ${problem.message}\n--- the helper\n${helper.log()}")
                failed += name
            }
        }
        val listed = LiveSupport.missingOps("kotlin")
        if (missing != listed) {
            println("FAIL missing: $missing, listed in live-methods.json: $listed")
            failed += "missing"
        }
        val left = LiveSupport.cleanUp(helper.socket, prefix)
        if (left.isNotEmpty()) {
            println("FAIL left behind: $left")
            failed += "left behind"
        }
    }
    return failed
}
