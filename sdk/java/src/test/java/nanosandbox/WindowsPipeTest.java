package nanosandbox;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import org.junit.jupiter.api.Test;

/**
 * Endpoint path to named pipe (protocol.md section 2.1). Pure Java: runs on
 * every OS against every vector in sdk/conformance/windows-endpoint-vectors.json.
 */
class WindowsPipeTest {

    static Path repoFile(String rel) {
        Path d = Path.of("").toAbsolutePath();
        for (int i = 0; i < 8 && d != null; i++) {
            Path c = d.resolve(rel);
            if (Files.exists(c)) {
                return c;
            }
            d = d.getParent();
        }
        throw new IllegalStateException(rel + " not found above " + Path.of("").toAbsolutePath());
    }

    @Test
    void everyVector() throws Exception {
        Json doc = Json.parse(Files.readString(
                repoFile("sdk/conformance/windows-endpoint-vectors.json"), StandardCharsets.UTF_8));
        List<Json> vectors = doc.getArr("vectors");
        assertTrue(vectors.size() >= 15, "vector count " + vectors.size());
        for (Json v : vectors) {
            String path = v.getStr("path");
            // A cwd that is never used: every vector is absolute.
            assertEquals(v.getStr("normalized"), WindowsPipe.normalize(path, "Z:\\unused"), path);
            assertEquals(v.getStr("pipe"), WindowsPipe.pipeName(path, "Z:\\unused"), path);
            assertEquals(v.getStr("pipe"), WindowsPipe.pipeName(path), path);
        }
    }

    @Test
    void specialCaseMappings() {
        // U+0130 -> i + U+0307 (full mapping, not per code point)
        assertEquals("c:\\i\u0307stanbul\\helper.sock", WindowsPipe.normalize("C:\\\u0130STANBUL\\helper.sock", null));
        // word-final capital sigma -> final sigma; elsewhere -> sigma
        assertEquals("c:\\\u03bf\u03b4\u03bf\u03c2\\\u03c3\u03b1\\helper.sock",
                WindowsPipe.normalize("C:\\\u039f\u0394\u039f\u03a3\\\u03a3\u0391\\helper.sock", null));
        assertEquals("c:\\\u03c3\\helper.sock", WindowsPipe.normalize("C:\\\u03a3\\helper.sock", null));
        assertEquals("c:\\data\\\u03c3\u03bf\u03c6\u03bf\u03c3.sock",
                WindowsPipe.normalize("C:\\data\\\u03a3\u039f\u03a6\u039f\u03a3.sock", null));
    }

    @Test
    void tableExamples() {
        String alice = "\\\\.\\pipe\\nanosb-535010f17aeef87b";
        assertEquals(alice, WindowsPipe.pipeName("C:\\Users\\alice\\.nanosandbox\\helper.sock"));
        assertEquals(alice, WindowsPipe.pipeName("c:/users/alice/.nanosandbox/helper.sock"));
        assertEquals(alice, WindowsPipe.pipeName("\\\\?\\C:\\Users\\alice\\.nanosandbox\\helper.sock"));
        assertEquals("\\\\.\\pipe\\nanosb-c8d731b7e0d01b9d",
                WindowsPipe.pipeName("\\\\?\\UNC\\fileserver\\share\\nanosb\\helper.sock"));
    }

    @Test
    void absoluteDetection() {
        assertTrue(WindowsPipe.isAbsolute("C:\\x"));
        assertTrue(WindowsPipe.isAbsolute("c:/x"));
        assertTrue(WindowsPipe.isAbsolute("\\\\server\\share\\x"));
        assertTrue(WindowsPipe.isAbsolute("\\\\?\\C:\\x"));
        assertTrue(WindowsPipe.isAbsolute("\\\\.\\pipe\\x"));
        assertTrue(WindowsPipe.isAbsolute("//server/share/x"));
        assertFalse(WindowsPipe.isAbsolute("helper.sock"));
        assertFalse(WindowsPipe.isAbsolute(".\\x"));
        assertFalse(WindowsPipe.isAbsolute("\\x"));
        assertFalse(WindowsPipe.isAbsolute("C:x"));
        assertFalse(WindowsPipe.isAbsolute("C:"));
        assertFalse(WindowsPipe.isAbsolute("1:\\x"));
    }

    @Test
    void relativePathsResolveLikeGetFullPathName() {
        String cwd = "C:\\Work\\Dir";
        assertEquals("c:\\work\\dir\\helper.sock", WindowsPipe.normalize("helper.sock", cwd));
        assertEquals("c:\\work\\dir\\x\\helper.sock", WindowsPipe.normalize(".\\x\\helper.sock", cwd));
        assertEquals("c:\\work\\helper.sock", WindowsPipe.normalize("..\\helper.sock", cwd));
        assertEquals("c:\\work\\dir\\a\\b", WindowsPipe.normalize("a//b", cwd));
        assertEquals("c:\\x\\helper.sock", WindowsPipe.normalize("\\x\\helper.sock", cwd));
        assertEquals("c:\\work\\dir\\x", WindowsPipe.normalize("C:x", cwd));
        assertEquals("c:\\work\\dir\\x", WindowsPipe.normalize("c:x", cwd));
        assertEquals("d:\\x", WindowsPipe.normalize("D:x", cwd));
        assertEquals("c:\\helper.sock", WindowsPipe.normalize("..\\..\\..\\helper.sock", cwd));
        // UNC current directory: the root is \\server\share\
        String unc = "\\\\srv\\share\\dir";
        assertEquals("\\\\srv\\share\\dir\\h.sock", WindowsPipe.normalize("h.sock", unc));
        assertEquals("\\\\srv\\share\\h.sock", WindowsPipe.normalize("\\h.sock", unc));
        assertEquals("\\\\srv\\share\\h.sock", WindowsPipe.normalize("..\\..\\h.sock", unc));
        // a relative path hashes like its absolute form
        assertEquals(WindowsPipe.pipeName("C:\\Work\\Dir\\helper.sock", "Z:\\"),
                WindowsPipe.pipeName("helper.sock", cwd));
    }

    @Test
    void absolutePathsAreNotCollapsed() {
        assertEquals("c:\\a\\..\\b\\.\\helper.sock", WindowsPipe.normalize("C:\\a\\..\\b\\.\\helper.sock", "Z:\\"));
    }

    @Test
    void pipeNameShape() {
        String name = WindowsPipe.pipeName("C:\\x\\helper.sock");
        assertTrue(name.startsWith(WindowsPipe.PIPE_PREFIX));
        assertTrue(name.substring(WindowsPipe.PIPE_PREFIX.length()).matches("[0-9a-f]{16}"), name);
    }

    @Test
    void osDetection() {
        assertTrue(WindowsPipe.isWindows("Windows 11"));
        assertTrue(WindowsPipe.isWindows("Windows Server 2022"));
        assertFalse(WindowsPipe.isWindows("Mac OS X"));
        assertFalse(WindowsPipe.isWindows("Linux"));
    }
}
