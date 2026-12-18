package nanosandbox;

import java.io.BufferedReader;
import java.io.Closeable;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStreamWriter;
import java.io.Writer;
import java.nio.channels.AsynchronousFileChannel;
import java.nio.charset.StandardCharsets;
import java.nio.file.AccessDeniedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/**
 * The named-pipe server identity check for Java, once per pipe per process
 * and pinned (docs/protocol/protocol.md section 2.1).
 *
 * <p>JDK 21 cannot call {@code GetNamedPipeServerProcessId} or
 * {@code GetSecurityInfo} on its own handle, so steps 1-3 run in the checker
 * {@code pipe-identity.ps1} (embedded as the resource
 * {@code nanosandbox/pipe-identity.ps1}), one Windows PowerShell process
 * started lazily and reused. Per pipe name:
 *
 * <ol>
 *   <li>open a <em>pin</em>: a connection that never carries data, with a
 *       pending read whose completion (EOF, error) ends the pin;</li>
 *   <li>ask the checker once ({@code ok} or {@code deny <reason>});</li>
 *   <li>cache "verified" while the pin is live; the next dial after the pin
 *       ends repeats 1-2.</li>
 * </ol>
 *
 * <p>While the pin is open the pipe object cannot be replaced, so the checked
 * server is the server of every connection opened while the pin is live.
 * Concurrent dials share one verification. A deny, or a checker that cannot
 * run, fails closed with an {@link AccessDeniedException} naming the pipe.
 */
final class PipeIdentity {

    /** A pin connection: kept open, never written. */
    interface Pin extends Closeable {
        /** Runs {@code onEnd} once when the connection ends (EOF or error). */
        void watch(Runnable onEnd);

        @Override
        void close();
    }

    /** Opens a pin to a pipe. */
    interface PinOpener {
        Pin open(String pipe) throws IOException;
    }

    /** Answers {@code ok} or {@code deny <reason>} for a pipe name. */
    interface Checker {
        String ask(String pipe) throws IOException;
    }

    private static volatile PipeIdentity shared;

    private final PinOpener opener;
    private final Checker checker;
    private final Map<String, Entry> entries = new HashMap<>();

    PipeIdentity(PinOpener opener, Checker checker) {
        this.opener = opener;
        this.checker = checker;
    }

    /** The process-wide instance: real pins and the PowerShell checker. */
    static PipeIdentity shared() {
        PipeIdentity p = shared;
        if (p == null) {
            synchronized (PipeIdentity.class) {
                p = shared;
                if (p == null) {
                    p = new PipeIdentity(PipeIdentity::openPin, PowerShellChecker::ask);
                    shared = p;
                }
            }
        }
        return p;
    }

    /** One pipe's pin and verification. */
    final class Entry {
        final String pipe;
        final CompletableFuture<Void> verified = new CompletableFuture<>();
        private volatile boolean live = true;
        private Pin pin;

        Entry(String pipe) {
            this.pipe = pipe;
        }

        /** Whether the pin is still open; a connection opened before this
         *  returned {@code true} reached the verified server. */
        boolean isLive() {
            return live;
        }

        /** Ends the pin (idempotent): uncache, then close the pin handle. */
        void end() {
            Pin p;
            synchronized (entries) {
                live = false;
                entries.remove(pipe, this);
                p = pin;
                pin = null;
            }
            if (p != null) {
                p.close();
            }
        }

        private void establish() {
            try {
                Pin p = opener.open(pipe);
                synchronized (entries) {
                    if (!live) {
                        p.close();
                        throw new AccessDeniedException(pipe, null, "pin ended");
                    }
                    pin = p;
                }
                p.watch(this::end);
                String answer = checker.ask(pipe);
                if ("ok".equals(answer)) {
                    verified.complete(null);
                    return;
                }
                String reason = answer != null && answer.startsWith("deny ")
                        ? answer.substring("deny ".length())
                        : "unexpected answer from the pipe identity checker: " + answer;
                throw new AccessDeniedException(pipe, null, reason);
            } catch (Throwable t) {
                end();
                verified.completeExceptionally(t);
            }
        }
    }

    /**
     * Returns a verified entry for {@code pipe}, verifying it first when no
     * live verified pin exists. The caller opens its connection and then
     * checks {@link Entry#isLive()}.
     */
    Entry ensure(String pipe) throws IOException {
        Entry e;
        boolean mine = false;
        synchronized (entries) {
            e = entries.get(pipe);
            if (e == null) {
                e = new Entry(pipe);
                entries.put(pipe, e);
                mine = true;
            }
        }
        if (mine) {
            e.establish();
        }
        try {
            e.verified.get();
        } catch (InterruptedException ie) {
            Thread.currentThread().interrupt();
            throw new java.nio.channels.ClosedByInterruptException();
        } catch (ExecutionException ee) {
            throw rethrow(pipe, ee.getCause());
        }
        return e;
    }

    /** Number of cached pins (tests). */
    int cached() {
        synchronized (entries) {
            return entries.size();
        }
    }

    /** A fresh exception per waiter (they may run on different threads). */
    private static IOException rethrow(String pipe, Throwable cause) {
        if (cause instanceof AccessDeniedException ad) {
            AccessDeniedException copy = new AccessDeniedException(ad.getFile(), ad.getOtherFile(), ad.getReason());
            copy.initCause(ad);
            return copy;
        }
        if (cause instanceof java.net.SocketException se) {
            java.net.SocketException copy = new java.net.SocketException(se.getMessage());
            copy.initCause(se);
            return copy;
        }
        return new IOException("cannot verify the server of named pipe " + pipe + ": " + cause, cause);
    }

    /** The real pin: a raw pipe connection with a pending read. */
    private static Pin openPin(String pipe) throws IOException {
        AsynchronousFileChannel ch = PipeChannel.openRaw(pipe);
        return new Pin() {
            @Override
            public void watch(Runnable onEnd) {
                PipeChannel.watch(ch, onEnd);
            }

            @Override
            public void close() {
                try {
                    ch.close();
                } catch (IOException ignored) {
                    // best effort
                }
            }
        };
    }

    /** The command line that runs a PowerShell script (section 2.1). */
    static List<String> powershellCommand(String systemRoot, String script) {
        String root = systemRoot == null || systemRoot.isEmpty() ? "C:\\Windows" : systemRoot;
        List<String> cmd = new ArrayList<>();
        cmd.add(root + "\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        cmd.add("-NoProfile");
        cmd.add("-NonInteractive");
        cmd.add("-ExecutionPolicy");
        cmd.add("Bypass");
        cmd.add("-File");
        cmd.add(script);
        return cmd;
    }

    /**
     * The single {@code pipe-identity.ps1} process (line protocol: it prints
     * {@code ready}, then answers each pipe name with {@code ok} or
     * {@code deny <reason>}). Started on first use; restarted on the next
     * question after it fails. Its reader threads are daemon threads, and it
     * exits when its stdin closes (with this JVM).
     */
    static final class PowerShellChecker {
        static final String RESOURCE = "pipe-identity.ps1";
        private static final long READY_TIMEOUT_MS = 60_000;
        private static final long ANSWER_TIMEOUT_MS = 30_000;

        private static PowerShellChecker instance;

        private final Process proc;
        private final Writer stdin;
        private final BlockingQueue<Optional<String>> lines = new LinkedBlockingQueue<>();
        private final StringBuffer stderr = new StringBuffer();

        private PowerShellChecker(Process proc) {
            this.proc = proc;
            this.stdin = new OutputStreamWriter(proc.getOutputStream(), StandardCharsets.UTF_8);
            daemon("nanosb-pipe-identity-out", () -> {
                try (BufferedReader r = new BufferedReader(
                        new InputStreamReader(proc.getInputStream(), StandardCharsets.UTF_8))) {
                    String line;
                    while ((line = r.readLine()) != null) {
                        lines.add(Optional.of(line.strip()));
                    }
                } catch (IOException ignored) {
                    // the process died
                }
                lines.add(Optional.empty());
            });
            daemon("nanosb-pipe-identity-err", () -> {
                try (BufferedReader r = new BufferedReader(
                        new InputStreamReader(proc.getErrorStream(), StandardCharsets.UTF_8))) {
                    String line;
                    while ((line = r.readLine()) != null) {
                        if (stderr.length() < 4096) {
                            stderr.append(line.strip()).append(' ');
                        }
                    }
                } catch (IOException ignored) {
                    // the process died
                }
            });
        }

        private static void daemon(String name, Runnable body) {
            Thread t = new Thread(body, name);
            t.setDaemon(true);
            t.start();
        }

        /** Asks the shared checker about {@code pipe}, starting it if needed; fails closed. */
        static synchronized String ask(String pipe) throws IOException {
            try {
                if (instance == null) {
                    instance = start();
                }
                return instance.question(pipe);
            } catch (IOException e) {
                if (instance != null) {
                    instance.destroy();
                    instance = null;
                }
                throw unavailable(pipe, e);
            }
        }

        /** The fail-closed error for a checker that cannot answer. */
        static AccessDeniedException unavailable(String pipe, IOException cause) {
            AccessDeniedException ad = new AccessDeniedException(pipe, null,
                    "cannot verify the server of named pipe " + pipe
                            + ": the pipe identity checker (powershell.exe) is unavailable: "
                            + cause.getMessage());
            ad.initCause(cause);
            return ad;
        }

        /** Copies the embedded script to a temp file and runs it with powershell.exe. */
        private static PowerShellChecker start() throws IOException {
            Path script = Files.createTempFile("nanosb-pipe-identity-", ".ps1");
            try (InputStream in = PipeIdentity.class.getResourceAsStream(RESOURCE)) {
                if (in == null) {
                    throw new IOException("the embedded nanosandbox/" + RESOURCE + " is missing");
                }
                Files.copy(in, script, StandardCopyOption.REPLACE_EXISTING);
            } catch (IOException e) {
                Files.deleteIfExists(script);
                throw e;
            }
            script.toFile().deleteOnExit();
            try {
                return launch(powershellCommand(System.getenv("SystemRoot"), script.toString()), READY_TIMEOUT_MS);
            } finally {
                // PowerShell has read the whole script once it prints "ready".
                try {
                    Files.deleteIfExists(script);
                } catch (IOException ignored) {
                    // deleteOnExit retries
                }
            }
        }

        /** Starts a checker process and waits for its {@code ready} line. */
        static PowerShellChecker launch(List<String> command, long readyTimeoutMs) throws IOException {
            Process proc = new ProcessBuilder(command).start();
            PowerShellChecker c = new PowerShellChecker(proc);
            try {
                String first = c.next(readyTimeoutMs);
                if (!"ready".equals(first)) {
                    throw new IOException("checker did not start: " + first);
                }
            } catch (IOException e) {
                c.destroy();
                throw e;
            }
            return c;
        }

        /** Kills the checker process. */
        void destroy() {
            proc.destroyForcibly();
        }

        /** One question, one answer line ({@code ok} or {@code deny <reason>}). */
        String question(String pipe) throws IOException {
            stdin.write(pipe + "\n");
            stdin.flush();
            return next(ANSWER_TIMEOUT_MS);
        }

        private String next(long timeoutMs) throws IOException {
            Optional<String> line;
            try {
                line = lines.poll(timeoutMs, TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                throw new IOException("interrupted while waiting for the checker");
            }
            if (line == null) {
                throw new IOException("no answer within " + timeoutMs + " ms");
            }
            if (line.isEmpty()) {
                // Let stderr drain for a moment so the cause is reported.
                try {
                    proc.waitFor(2, TimeUnit.SECONDS);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                }
                String err = stderr.toString().strip();
                throw new IOException("the checker exited"
                        + (proc.isAlive() ? "" : " with code " + proc.exitValue())
                        + (err.isEmpty() ? "" : ": " + err));
            }
            return line.get();
        }
    }
}
