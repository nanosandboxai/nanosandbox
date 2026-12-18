// Docker: create a sandbox with Docker enabled, wait for dockerd, and run
// hello-world inside the microVM.
//
//   sdk/kotlin/gradlew -p sdk/kotlin --no-daemon -q exampleDocker [--args="<socket>"]
//
// Endpoint: the argument, else NANOSB_SOCKET; with neither, the example starts
// its own helper with ManagedRuntime (provisioning it if needed).
// Image: NANOSB_DOCKER_IMAGE (default ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a).
// Exits 2 when the helper does not advertise the "docker" capability.

package nanosandbox.examples.docker

import kotlin.system.exitProcess
import nanosandbox.ManagedRuntime
import nanosandbox.NanosbError
import nanosandbox.kt.KotlinClient
import nanosandbox.kt.KtJson

private const val LANG = "kotlin"

fun main(args: Array<String>) {
    val code = try {
        run(args)
    } catch (e: Exception) {
        System.err.println("error: $e")
        1
    }
    if (code == 0) println("OK")
    exitProcess(code)
}

private fun run(args: Array<String>): Int {
    var socket = args.firstOrNull() ?: System.getenv("NANOSB_SOCKET")
    var rt: ManagedRuntime? = null
    var client: KotlinClient? = null
    val name = "example-docker-$LANG-${ProcessHandle.current().pid()}"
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
        if (!c.supports("docker")) {
            println("docker capability not advertised by this helper")
            return 2
        }

        val docker = KtJson.obj()
        docker.set("enabled", KtJson.bool(true))
        docker.set("data_size_bytes", KtJson.num(4294967296.0))
        val spec = KtJson.obj()
        spec.set("image", KtJson.str(env("NANOSB_DOCKER_IMAGE", "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a")))
        spec.set("name", KtJson.str(name))
        spec.set("cpus", KtJson.num(2.0))
        spec.set("memory_mb", KtJson.num(3072.0))
        spec.set("user", KtJson.str("developer"))
        spec.set("home", KtJson.str("/home/developer"))
        spec.set("detached", KtJson.bool(true))
        spec.set("docker", docker)
        val box = c.create(spec)
        println("created $name (${box.state()})")

        val start = System.nanoTime()
        while (true) {
            val info = box.exec("docker", arrayOf("info"))
            val elapsed = (System.nanoTime() - start) / 1_000_000_000L
            if (info.getInt("exit_code") == 0L) {
                println("dockerd ready after $elapsed s")
                break
            }
            check(elapsed < 180) { "dockerd not ready after 180 s: ${info.getStr("stderr")}" }
            Thread.sleep(3000)
        }

        val out = box.exec("docker", arrayOf("run", "--rm", "--network", "host", "hello-world"))
        val exit = out.getInt("exit_code")
        val stdout = out.getStr("stdout") ?: ""
        println("docker run exit=$exit")
        printLines(stdout)
        check(exit == 0L && stdout.contains("Hello from Docker!")) { "docker run failed: ${out.getStr("stderr")}" }

        box.stop(false)
        println("stopped")
        box.remove(true)
        println("removed")
        return 0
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
