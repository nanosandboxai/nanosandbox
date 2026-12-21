package nanosandbox;

import java.io.IOException;
import java.net.SocketException;
import java.nio.charset.StandardCharsets;
import java.nio.file.AccessDeniedException;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayDeque;
import java.util.Deque;
import java.util.Locale;

/**
 * The Windows named-pipe endpoint (docs/protocol/protocol.md section 2.1).
 *
 * <p>On Windows an endpoint path ({@code helper.sock}, the {@code --socket} of
 * {@code nanosb-runtime serve}, the path printed by {@code nanosb-conformance})
 * names the named pipe {@code \\.\pipe\nanosb-<h>} instead of a Unix socket.
 * {@link #pipeName(String)} computes that name; it is pure Java and works on
 * every OS. {@link Connection} dials the pipe on Windows through
 * {@code connect}: it requires the endpoint file, makes sure the server runs as
 * the current Windows user (checked once per pipe per process while a pin
 * connection stays open, see {@code PipeIdentity}), and only then opens the
 * request connection.
 */
public final class WindowsPipe {

    /** Every nanosandbox pipe name starts with this prefix. */
    public static final String PIPE_PREFIX = "\\\\.\\pipe\\nanosb-";

    /** How many times a dial re-verifies when the pin ends while it opens. */
    private static final int VERIFY_ATTEMPTS = 3;

    private WindowsPipe() {
    }

    /** Reports whether this JVM runs on Windows (named pipes instead of Unix sockets). */
    public static boolean isWindows() {
        return isWindows(System.getProperty("os.name", ""));
    }

    static boolean isWindows(String osName) {
        return osName.toLowerCase(Locale.ROOT).startsWith("windows");
    }

    /**
     * The named pipe {@code \\.\pipe\nanosb-<h>} for an endpoint path, where
     * {@code <h>} is the first 16 hex characters of the SHA-256 of the UTF-8
     * normalised path. A relative path is resolved against {@code user.dir}.
     */
    public static String pipeName(String endpoint) {
        return pipeName(endpoint, System.getProperty("user.dir", ""));
    }

    /**
     * Like {@link #pipeName(String)}, resolving a relative path against
     * {@code cwd} (an absolute Windows directory) with
     * {@code GetFullPathNameW} semantics.
     */
    public static String pipeName(String endpoint, String cwd) {
        byte[] digest;
        try {
            digest = MessageDigest.getInstance("SHA-256")
                    .digest(normalize(endpoint, cwd).getBytes(StandardCharsets.UTF_8));
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 is unavailable", e);
        }
        StringBuilder sb = new StringBuilder(PIPE_PREFIX.length() + 16).append(PIPE_PREFIX);
        for (int i = 0; i < 8; i++) {
            sb.append(Character.forDigit((digest[i] >> 4) & 0xf, 16));
            sb.append(Character.forDigit(digest[i] & 0xf, 16));
        }
        return sb.toString();
    }

    /**
     * The string whose SHA-256 names the pipe (section 2.1 steps 1-4): an
     * absolute path verbatim (no {@code .}/{@code ..} collapsing), a relative
     * one resolved against {@code cwd}; {@code /} read as {@code \}; the
     * verbatim prefix {@code \\?\} (and {@code \\?\UNC\}) removed; then the
     * Unicode default full lowercase mapping ({@code toLowerCase(Locale.ROOT)}:
     * {@code İ} becomes {@code i̇}, a word-final {@code Σ} becomes
     * {@code ς}).
     */
    public static String normalize(String endpoint, String cwd) {
        String s = endpoint.replace('/', '\\');
        if (!isAbsolute(s)) {
            s = fullPath(s, cwd == null ? "" : cwd.replace('/', '\\'));
        }
        if (s.startsWith("\\\\?\\UNC\\")) {
            s = "\\\\" + s.substring("\\\\?\\UNC\\".length());
        } else if (s.startsWith("\\\\?\\")) {
            s = s.substring("\\\\?\\".length());
        }
        return s.toLowerCase(Locale.ROOT);
    }

    /**
     * Section 2.1 step 1: after reading {@code /} as {@code \}, a path is
     * absolute when it starts with {@code \\} (UNC, {@code \\?\},
     * {@code \\.\}) or with a drive letter, {@code :} and a separator.
     */
    static boolean isAbsolute(String path) {
        String s = path.replace('/', '\\');
        if (s.startsWith("\\\\")) {
            return true;
        }
        return s.length() >= 3 && isDriveLetter(s.charAt(0)) && s.charAt(1) == ':' && s.charAt(2) == '\\';
    }

    private static boolean isDriveLetter(char c) {
        return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
    }

    /**
     * Resolves a relative path (backslashes only) against {@code cwd} like
     * {@code GetFullPathNameW}: {@code x} joins {@code cwd}, {@code \x} takes
     * the root of {@code cwd} (drive or UNC share), {@code C:x} joins
     * {@code cwd} when it is on drive C and {@code C:\} otherwise (the
     * per-drive current directories of {@code cmd.exe} are not visible to
     * Java); {@code .}, {@code ..} and repeated separators collapse.
     */
    static String fullPath(String path, String cwd) {
        String joined;
        if (path.startsWith("\\")) {
            joined = root(cwd) + path.substring(1);
        } else if (path.length() >= 2 && isDriveLetter(path.charAt(0)) && path.charAt(1) == ':') {
            String rest = path.substring(2);
            boolean sameDrive = cwd.length() >= 2 && cwd.charAt(1) == ':'
                    && Character.toUpperCase(cwd.charAt(0)) == Character.toUpperCase(path.charAt(0));
            joined = sameDrive ? cwd + "\\" + rest : path.substring(0, 2) + "\\" + rest;
        } else {
            joined = cwd + "\\" + path;
        }
        return collapse(joined);
    }

    /** The root of an absolute directory: {@code C:\} or {@code \\server\share\}. */
    private static String root(String dir) {
        if (dir.startsWith("\\\\")) {
            int server = dir.indexOf('\\', 2);
            if (server < 0) {
                return dir + "\\";
            }
            int share = dir.indexOf('\\', server + 1);
            return share < 0 ? dir + "\\" : dir.substring(0, share + 1);
        }
        if (dir.length() >= 2 && dir.charAt(1) == ':') {
            return dir.substring(0, 2) + "\\";
        }
        return "\\";
    }

    /** Collapses {@code .}, {@code ..} and repeated separators below the root. */
    private static String collapse(String path) {
        String root = root(path);
        Deque<String> parts = new ArrayDeque<>();
        for (String part : path.substring(Math.min(root.length(), path.length())).split("\\\\")) {
            if (part.isEmpty() || part.equals(".")) {
                continue;
            }
            if (part.equals("..")) {
                parts.pollLast();
                continue;
            }
            parts.addLast(part);
        }
        String body = String.join("\\", parts);
        boolean trailing = path.endsWith("\\") && !body.isEmpty();
        return root + body + (trailing ? "\\" : "");
    }

    /**
     * Dials the named pipe of {@code endpoint} (Windows only): fails like a
     * missing Unix socket ({@link SocketException}) when the endpoint file does
     * not exist, verifies the server's user, then opens the request
     * connection. No byte is written to a pipe whose server is not the current
     * user ({@link AccessDeniedException} naming the pipe).
     */
    static PipeChannel connect(String endpoint) throws IOException {
        boolean exists;
        try {
            exists = Files.exists(Path.of(endpoint));
        } catch (InvalidPathException e) {
            exists = false;
        }
        if (!exists) {
            throw new SocketException("No such file or directory: " + endpoint);
        }
        String pipe = pipeName(endpoint);
        for (int i = 0; i < VERIFY_ATTEMPTS; i++) {
            PipeIdentity.Entry pin = PipeIdentity.shared().ensure(pipe);
            PipeChannel ch = PipeChannel.open(pipe);
            // The pin was still open after this connection was made, so the
            // pipe object (and its server) cannot have been replaced.
            if (pin.isLive()) {
                return ch;
            }
            ch.close();
        }
        throw new AccessDeniedException(pipe, null,
                "the server of named pipe " + pipe + " went away while it was being verified");
    }
}
