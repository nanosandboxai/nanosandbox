// The first use of the SDK on a computer without the runtime
// (LiveSupport.firstUse, shared with the Java SDK), with a sandbox made
// through the Kotlin SDK.

@file:JvmName("FirstUse")

package nanosandbox.kt

import nanosandbox.LiveSupport

/** The program LiveSupport.firstUse starts with an environment of its own. */
fun main(args: Array<String>) {
    LiveSupport.firstUseProgram(args[0]) { socket, spec ->
        KotlinClient.connect(socket).create(spec).exec("echo", arrayOf("first"))
    }
}
