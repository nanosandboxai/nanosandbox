package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.stream.Stream;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;

/**
 * ManagedRuntime's OS decisions (helper lookup, provisioner, command lines),
 * exercised for both Windows and POSIX on every OS, plus the embedded
 * scripts staying identical to scripts/sdk/.
 */
class ManagedRuntimeTest {

    private Path tmp;

    @BeforeEach
    void setUp() throws IOException {
        tmp = Files.createTempDirectory("nanosb-mrt-");
    }

    @AfterEach
    void tearDown() throws IOException {
        try (Stream<Path> s = Files.walk(tmp)) {
            s.sorted(Comparator.reverseOrder()).forEach(p -> p.toFile().delete());
        }
    }

    private Path touch(Path p, boolean exec) throws IOException {
        Files.createDirectories(p.getParent());
        Files.writeString(p, "x");
        if (exec) {
            p.toFile().setExecutable(true);
        }
        return p;
    }

    @Test
    void windowsHelperLookupOrder() throws IOException {
        Path cwd = Files.createDirectories(tmp.resolve("repo/sdk/java"));
        Path profile = Files.createDirectories(tmp.resolve("profile"));
        Map<String, String> env = new HashMap<>();
        env.put("USERPROFILE", profile.toString());

        // nothing installed
        assertNull(ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));

        // 4. the repo's target\debug, walking up from the cwd
        Path repo = touch(tmp.resolve("repo/target/debug/nanosb-runtime.exe"), false);
        assertEquals(repo.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));
        // the POSIX name is not picked up on Windows and vice versa
        assertNull(ManagedRuntime.findRuntimeBin(false, env, "/nonexistent", cwd));

        // 3. PATH (";"-separated; the key is case-insensitive: "Path")
        Path onPath = touch(tmp.resolve("p2/nanosb-runtime.exe"), false);
        env.put("Path", tmp.resolve("p1") + ";" + tmp.resolve("p2"));
        assertEquals(onPath.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));

        // 2. %USERPROFILE%\.nanosandbox\bin (default NANOSB_HOME)
        Path bundled = touch(profile.resolve(".nanosandbox/bin/nanosb-runtime.exe"), false);
        assertEquals(bundled.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));

        // 2'. %NANOSB_HOME%\bin wins over the default home
        Path home = Files.createDirectories(tmp.resolve("home"));
        env.put("NANOSB_HOME", home.toString());
        assertEquals(onPath.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));
        Path homed = touch(home.resolve("bin/nanosb-runtime.exe"), false);
        assertEquals(homed.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));

        // 1. NANOSB_RUNTIME_BIN
        Path explicit = touch(tmp.resolve("custom/rt.exe"), false);
        env.put("NANOSB_RUNTIME_BIN", explicit.toString());
        assertEquals(explicit.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));
        // a NANOSB_RUNTIME_BIN that does not exist falls through
        env.put("NANOSB_RUNTIME_BIN", tmp.resolve("missing.exe").toString());
        assertEquals(homed.toString(), ManagedRuntime.findRuntimeBin(true, env, "/nonexistent", cwd));
    }

    @Test
    void windowsHomeDefaultsToUserProfile() {
        Map<String, String> env = new HashMap<>();
        env.put("USERPROFILE", "/profiles/alice");
        assertEquals(Path.of("/profiles/alice", ".nanosandbox"), ManagedRuntime.nanosbHome(true, env, "/home/x"));
        env.clear();
        env.put("userprofile", "/profiles/bob");
        assertEquals(Path.of("/profiles/bob", ".nanosandbox"), ManagedRuntime.nanosbHome(true, env, "/home/x"));
        env.clear();
        assertEquals(Path.of("/home/x", ".nanosandbox"), ManagedRuntime.nanosbHome(true, env, "/home/x"));
        env.put("NANOSB_HOME", "/opt/nb");
        assertEquals(Path.of("/opt/nb"), ManagedRuntime.nanosbHome(true, env, "/home/x"));
        // POSIX ignores USERPROFILE
        Map<String, String> posix = new HashMap<>();
        posix.put("USERPROFILE", "/profiles/alice");
        assertEquals(Path.of("/home/x", ".nanosandbox"), ManagedRuntime.nanosbHome(false, posix, "/home/x"));
    }

    @Test
    void posixHelperLookupUnchanged() throws IOException {
        Path cwd = Files.createDirectories(tmp.resolve("repo/sdk/java"));
        Map<String, String> env = new HashMap<>();
        if (!WindowsPipe.isWindows()) { // a ":"-separated PATH cannot hold C:\ paths
            Path onPath = touch(tmp.resolve("bin1/nanosb-runtime"), true);
            env.put("PATH", tmp.resolve("bin0") + ":" + tmp.resolve("bin1"));
            assertEquals(onPath.toString(), ManagedRuntime.findRuntimeBin(false, env, tmp.toString(), cwd));
        }
        Path bundled = touch(tmp.resolve(".nanosandbox/bin/nanosb-runtime"), true);
        assertEquals(bundled.toString(), ManagedRuntime.findRuntimeBin(false, env, tmp.toString(), cwd));
    }

    @Test
    void provisionerLookup() throws IOException {
        Path cwd = Files.createDirectories(tmp.resolve("repo/sdk/java"));
        Map<String, String> env = new HashMap<>();
        assertNull(ManagedRuntime.findProvisioner(true, env, cwd));
        Path sh = touch(tmp.resolve("repo/scripts/sdk/ensure-runtime.sh"), true);
        assertNull(ManagedRuntime.findProvisioner(true, env, cwd), "Windows needs the .ps1");
        assertEquals(sh.toString(), ManagedRuntime.findProvisioner(false, env, cwd));
        Path ps1 = touch(tmp.resolve("repo/scripts/sdk/ensure-runtime.ps1"), false);
        assertEquals(ps1.toString(), ManagedRuntime.findProvisioner(true, env, cwd));
        Path custom = touch(tmp.resolve("custom.ps1"), false);
        env.put("nanosb_provisioner", custom.toString());
        assertEquals(custom.toString(), ManagedRuntime.findProvisioner(true, env, cwd));
    }

    @Test
    void repoProvisionerIsFoundFromTheSdkDirectory() {
        // Maven runs the tests in sdk/java: the repo's scripts/sdk is two levels up.
        String ps1 = ManagedRuntime.findProvisioner(true, Map.of(), Path.of("").toAbsolutePath());
        assertNotNull(ps1);
        assertTrue(ps1.endsWith("ensure-runtime.ps1"), ps1);
    }

    @Test
    void provisionerCommandLines() {
        Map<String, String> env = new HashMap<>();
        env.put("SystemRoot", "C:\\Windows");
        assertEquals(List.of("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
                        "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File",
                        "C:\\repo\\scripts\\sdk\\ensure-runtime.ps1"),
                ManagedRuntime.provisionerCommand(true, "C:\\repo\\scripts\\sdk\\ensure-runtime.ps1", env));
        assertEquals(List.of("bash", "/repo/scripts/sdk/ensure-runtime.sh"),
                ManagedRuntime.provisionerCommand(false, "/repo/scripts/sdk/ensure-runtime.sh", env));
    }

    @Test
    void runtimeExeName() {
        assertEquals("nanosb-runtime.exe", ManagedRuntime.runtimeExe(true));
        assertEquals("nanosb-runtime", ManagedRuntime.runtimeExe(false));
    }

    static String resource(String name) throws IOException {
        try (InputStream in = ManagedRuntime.class.getResourceAsStream(name)) {
            assertNotNull(in, "resource nanosandbox/" + name);
            return new String(in.readAllBytes(), StandardCharsets.UTF_8).replace("\r\n", "\n");
        }
    }

    static String script(String name) throws IOException {
        return Files.readString(WindowsPipeTest.repoFile("scripts/sdk/" + name), StandardCharsets.UTF_8)
                .replace("\r\n", "\n");
    }

    @Test
    void embeddedPipeIdentityCheckerMatchesScripts() throws IOException {
        assertEquals(script("pipe-identity.ps1"), resource(PipeIdentity.PowerShellChecker.RESOURCE),
                "sdk/java/src/main/resources/nanosandbox/pipe-identity.ps1 must be a verbatim copy of "
                        + "scripts/sdk/pipe-identity.ps1");
    }

    @Test
    void embeddedProvisionerMatchesScripts() throws IOException {
        assertEquals(script("ensure-runtime.sh"), ManagedRuntime.EMBEDDED_PROVISIONER,
                "ManagedRuntime.EMBEDDED_PROVISIONER must be a verbatim copy of scripts/sdk/ensure-runtime.sh");
    }

    @Test
    void embeddedWindowsProvisionerMatchesScripts() throws IOException {
        assertEquals(script("ensure-runtime.ps1"), resource(ManagedRuntime.EMBEDDED_PROVISIONER_PS1),
                "sdk/java/src/main/resources/nanosandbox/ensure-runtime.ps1 must be a verbatim copy of "
                        + "scripts/sdk/ensure-runtime.ps1");
    }
}
