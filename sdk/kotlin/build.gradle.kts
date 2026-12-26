plugins {
    `java-library`
    kotlin("jvm") version "2.2.20"
    `maven-publish`
}

group = "ai.nanosandbox"
version = "0.4.0"

repositories {
    mavenCentral()
}

java {
    toolchain {
        languageVersion.set(JavaLanguageVersion.of(21))
    }
    withSourcesJar()
    withJavadocJar()
}

sourceSets {
    create("javaSdk") {
        java.srcDirs("../java/src/main/java", "src/nanosandbox")
        java.include("**/*.java")
        kotlin.setSrcDirs(emptyList<String>())
        // nanosandbox/pipe-identity.ps1 + ensure-runtime.ps1 (Windows checker and provisioner)
        resources.setSrcDirs(listOf("../java/src/main/resources"))
    }
    named("main") {
        kotlin.srcDirs("src/nanosandbox")
        compileClasspath += sourceSets["javaSdk"].output
        runtimeClasspath += sourceSets["javaSdk"].output
    }
    create("tools") {
        kotlin.srcDirs("conformance", "e2e", "src/test")
        // What the live tests share with the Java SDK's (no JUnit in it).
        java.srcDir("../java/src/test/java")
        java.include("nanosandbox/LiveSupport.java")
        compileClasspath += sourceSets["main"].output + sourceSets["javaSdk"].output + configurations["runtimeClasspath"]
        runtimeClasspath += output + compileClasspath
    }
    // Runnable examples (examples/*.kt); not part of the published jar.
    create("examples") {
        kotlin.srcDirs("examples")
        compileClasspath += sourceSets["main"].output + sourceSets["javaSdk"].output + configurations["runtimeClasspath"]
        runtimeClasspath += output + compileClasspath
    }
}

dependencies {
    implementation(kotlin("stdlib"))
}

tasks.named<Jar>("jar") {
    from(sourceSets["javaSdk"].output)
}

val isWindows = System.getProperty("os.name").lowercase().startsWith("windows")
val defaultHarness = layout.projectDirectory.dir("../../target/debug")
    .file(if (isWindows) "nanosb-conformance.exe" else "nanosb-conformance").asFile.absolutePath

tasks.register<JavaExec>("smokeTest") {
    group = "verification"
    description = "Runs the Kotlin facade smoke test against a fake helper (in-process on " +
        "macOS/Linux, plus the nanosb-conformance harness; the harness only on Windows)."
    mainClass.set("nanosandbox.kt.SmokeTestKt")
    classpath = sourceSets["tools"].runtimeClasspath
    workingDir = layout.projectDirectory.dir("../..").asFile
    environment("NANOSB_CONFORMANCE_BIN", System.getenv("NANOSB_CONFORMANCE_BIN") ?: defaultHarness)
}

tasks.register<JavaExec>("conformance") {
    group = "verification"
    description = "Runs the 40 protocol conformance scenarios via the Kotlin driver."
    mainClass.set("nanosandbox.kt.RunKt")
    classpath = sourceSets["tools"].runtimeClasspath
    workingDir = layout.projectDirectory.dir("../..").asFile
    val harness = System.getenv("NANOSB_CONFORMANCE_BIN") ?: defaultHarness
    environment("NANOSB_CONFORMANCE_BIN", harness)
}

tasks.register<JavaExec>("e2e") {
    group = "verification"
    description = "Runs the live tests (opt-in: NANOSB_E2E=1; needs the helper) [--args=\"smoke corpus first-use\"]."
    mainClass.set("nanosandbox.kt.E2EKt")
    classpath = sourceSets["tools"].runtimeClasspath
    workingDir = layout.projectDirectory.dir("../..").asFile
}

// Examples: `gradlew exampleQuickstart` / `gradlew exampleDocker`. The helper
// endpoint is `--args="<socket>"` (an absolute path; or NANOSB_SOCKET); with
// neither, the example starts its own helper with ManagedRuntime.
for ((task, main) in listOf(
    "exampleQuickstart" to "nanosandbox.examples.quickstart.QuickstartKt",
    "exampleDocker" to "nanosandbox.examples.docker.DockerKt",
)) {
    tasks.register<JavaExec>(task) {
        group = "examples"
        description = "Runs examples/${task.removePrefix("example")}.kt [--args=\"<socket>\"]."
        mainClass.set(main)
        classpath = sourceSets["examples"].runtimeClasspath
    }
}

publishing {
    publications {
        create<MavenPublication>("maven") {
            artifactId = "nanosandbox-sdk-kotlin"
            from(components["java"])
            pom {
                name.set("nanosandbox-sdk-kotlin")
                description.set("Kotlin facade over the nanosandbox Java SDK (nanosb-protocol v1.0.0)")
                url.set("https://github.com/nanosandboxai/nanosandbox")
                licenses {
                    license {
                        name.set("Apache-2.0")
                        url.set("https://www.apache.org/licenses/LICENSE-2.0.txt")
                    }
                }
                developers {
                    developer {
                        name.set("DevDone Labs")
                        organization.set("nanosandboxai")
                    }
                }
                scm {
                    connection.set("scm:git:https://github.com/nanosandboxai/nanosandbox.git")
                    url.set("https://github.com/nanosandboxai/nanosandbox")
                }
            }
        }
    }
    repositories {
        maven {
            name = "local-repo"
            val target = providers.gradleProperty("mavenRepoUrl").orNull
                ?: layout.buildDirectory.dir("maven-repo").get().asFile.absolutePath
            url = uri(target)
        }
    }
}
