// Quickstart: create a sandbox, run a command, use the filesystem, read the
// logs, then stop and remove it.
//
//   sdk/kotlin/gradlew -p sdk/kotlin --no-daemon -q exampleQuickstart [--args="<socket>"]
//
// Endpoint: the argument, else NANOSB_SOCKET; with neither, the example starts
// its own helper with ManagedRuntime (provisioning it if needed).
// Image: NANOSB_EXAMPLE_IMAGE (default docker.io/library/alpine:latest).

package nanosandbox.examples.quickstart

import kotlin.system.exitProcess
import nanosandbox.ManagedRuntime
import nanosandbox.NanosbError
import nanosandbox.kt.KotlinClient
import nanosandbox.kt.KtJson

private const val LANG = "kotlin"

fun main(args: Array<String>) {
    try {
        run(args)
        println("OK")
    } catch (e: Exception) {
        System.err.println("error: $e")
        exitProcess(1)
    }
}

private fun run(args: Array<String>) {
    var socket = args.firstOrNull() ?: System.getenv("NANOSB_SOCKET")
    var rt: ManagedRuntime? = null
    var client: KotlinClient? = null
    val name = "example-$LANG-${ProcessHandle.current().pid()}"
    try {
        if (!socket.isNullOrEmpty()) {
            println("mode: connect $socket")
        } else {
            rt = ManagedRuntime.start()
            socket = rt.socket.toString()
            println("mode: managed $socket")
        }
        val c = KotlinClient.connect(socket)
        client = c
        println("protocol: ${c.protocolVersion()}")
        println("capabilities: ${c.capabilities().joinToString(",")}")

        val spec = KtJson.obj()
        spec.set("image", KtJson.str(env("NANOSB_EXAMPLE_IMAGE", "docker.io/library/alpine:latest")))
        spec.set("name", KtJson.str(name))
        spec.set("cpus", KtJson.num(1.0))
        spec.set("memory_mb", KtJson.num(512.0))
        spec.set("detached", KtJson.bool(true))
        val box = c.create(spec)
        println("created $name (${box.state()})")

        val out = box.exec("sh", arrayOf("-c", "echo hello from $LANG SDK; uname -sm"))
        println("exec exit=${out.getInt("exit_code")}")
        printLines(out.getStr("stdout"))

        val content = "written by the $LANG SDK\n"
        box.fsWrite("/tmp/example.txt", content.toByteArray(Charsets.UTF_8), false)
        val back = box.fsReadToString("/tmp/example.txt")
        println("fs read: ${back?.trim() ?: ""}")
        check(back == content) { "fs read mismatch: $back" }

        val lines = box.logs(5)
        println("logs: ${lines.size} lines")
        for (line in lines) {
            println("  | ${(line.getStr("data") ?: "").trimEnd()}")
        }

        box.stop(false)
        println("stopped")
        box.remove(true)
        println("removed")
    } finally {
        cleanup(client, name, rt)
    }
}

/** Removes the sandbox if it still exists, then stops the managed helper. */
private fun cleanup(client: KotlinClient?, name: String, rt: ManagedRuntime?) {
    if (client != null) {
        try {
            client.get(name)
            client.sandbox(name).remove(true)
        } catch (e: NanosbError) {
            if (!e.isNotFound) System.err.println("cleanup: $e")
        } catch (e: Exception) {
            System.err.println("cleanup: $e")
        }
    }
    rt?.close()
}

private fun printLines(text: String?) {
    if (text.isNullOrEmpty()) return
    text.split(Regex("\\r?\\n")).dropLastWhile { it.isEmpty() }.forEach { println("  | $it") }
}

private fun env(key: String, def: String): String = System.getenv(key)?.takeIf { it.isNotEmpty() } ?: def
