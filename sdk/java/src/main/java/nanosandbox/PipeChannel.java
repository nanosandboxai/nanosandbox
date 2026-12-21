package nanosandbox;

import java.io.IOException;
import java.net.SocketException;
import java.nio.ByteBuffer;
import java.nio.channels.AsynchronousCloseException;
import java.nio.channels.AsynchronousFileChannel;
import java.nio.channels.ClosedByInterruptException;
import java.nio.channels.CompletionHandler;
import java.nio.file.FileSystemException;
import java.nio.file.NoSuchFileException;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Future;

/**
 * A client connection to a Windows named pipe, made with JDK-only APIs.
 *
 * <p>{@link AsynchronousFileChannel#open} on {@code \\.\pipe\name} calls
 * {@code CreateFileW(GENERIC_READ | GENERIC_WRITE, OPEN_EXISTING,
 * FILE_FLAG_OVERLAPPED)}: the JDK's Windows path parser reads
 * {@code \\.\pipe\name} as a UNC path (server {@code .}, share {@code pipe}),
 * so {@code Path.of} accepts it, and a path that short is passed to Win32
 * unchanged. Overlapped I/O makes the handle full duplex: a read pending on
 * one thread never blocks a write from another. The position argument of
 * the positional read/write is ignored for pipes (0 is passed). The default
 * completion port's threads are daemon threads.
 *
 * <p>Java channels cannot ask for identification-level impersonation, so the
 * open uses the default; the server's identity is checked before any byte is
 * written ({@code PipeIdentity}).
 */
final class PipeChannel implements Connection.Transport {

    /** How long {@link #openRaw} retries while every pipe instance is busy. */
    static final long BUSY_WAIT_MS = 5_000;

    private final AsynchronousFileChannel ch;
    private final String pipe;
    private volatile boolean closed;

    private PipeChannel(AsynchronousFileChannel ch, String pipe) {
        this.ch = ch;
        this.pipe = pipe;
    }

    /** Opens a request connection to {@code pipe}. */
    static PipeChannel open(String pipe) throws IOException {
        return new PipeChannel(openRaw(pipe), pipe);
    }

    /**
     * Opens {@code pipe} for reading and writing. {@code ERROR_PIPE_BUSY} is
     * retried for up to {@link #BUSY_WAIT_MS}; a missing pipe fails like a
     * missing Unix socket ({@link SocketException}).
     */
    static AsynchronousFileChannel openRaw(String pipe) throws IOException {
        long deadline = System.nanoTime() + BUSY_WAIT_MS * 1_000_000L;
        long sleep = 5;
        while (true) {
            try {
                return AsynchronousFileChannel.open(
                        Path.of(pipe), StandardOpenOption.READ, StandardOpenOption.WRITE);
            } catch (NoSuchFileException e) {
                SocketException se = new SocketException("No such file or directory: named pipe " + pipe);
                se.initCause(e);
                throw se;
            } catch (FileSystemException e) {
                // ERROR_PIPE_BUSY (231) surfaces as a plain FileSystemException
                // ("All pipe instances are busy."). The JDK does not expose the
                // error code and the reason is localized, so every plain
                // FileSystemException is retried until the deadline. Its
                // subclasses (access denied, not found, ...) fail at once.
                if (e.getClass() != FileSystemException.class || System.nanoTime() >= deadline) {
                    throw e;
                }
            }
            try {
                Thread.sleep(sleep);
            } catch (InterruptedException ie) {
                Thread.currentThread().interrupt();
                throw new ClosedByInterruptException();
            }
            sleep = Math.min(sleep * 2, 50);
        }
    }

    /**
     * Starts a pending read on {@code ch} whose completion, whatever it is
     * (EOF, data, error, close), runs {@code onEnd} once.
     */
    static void watch(AsynchronousFileChannel ch, Runnable onEnd) {
        ch.read(ByteBuffer.allocate(1), 0, null, new CompletionHandler<Integer, Void>() {
            @Override
            public void completed(Integer n, Void a) {
                onEnd.run();
            }

            @Override
            public void failed(Throwable t, Void a) {
                onEnd.run();
            }
        });
    }

    /** Reads at least one byte, or returns -1 at end of stream. */
    @Override
    public int read(ByteBuffer dst) throws IOException {
        Future<Integer> f = ch.read(dst, 0);
        try {
            return f.get();
        } catch (InterruptedException e) {
            close();
            Thread.currentThread().interrupt();
            throw new ClosedByInterruptException();
        } catch (ExecutionException e) {
            if (closed) {
                throw new AsynchronousCloseException();
            }
            // ReadFile reports the end of a pipe as an error
            // (ERROR_BROKEN_PIPE / ERROR_PIPE_NOT_CONNECTED), not as EOF.
            if (e.getCause() instanceof IOException) {
                return -1;
            }
            throw new IOException("read from " + pipe + " failed", e.getCause());
        }
    }

    /** Writes all remaining bytes of {@code src}. */
    @Override
    public void write(ByteBuffer src) throws IOException {
        while (src.hasRemaining()) {
            Future<Integer> f = ch.write(src, 0);
            try {
                f.get();
            } catch (InterruptedException e) {
                close();
                Thread.currentThread().interrupt();
                throw new ClosedByInterruptException();
            } catch (ExecutionException e) {
                if (closed) {
                    throw new AsynchronousCloseException();
                }
                Throwable c = e.getCause();
                if (c instanceof IOException io) {
                    throw io;
                }
                throw new IOException("write to " + pipe + " failed", c);
            }
        }
    }

    /** Closes the pipe handle (idempotent); a pending read completes. */
    @Override
    public void close() {
        closed = true;
        try {
            ch.close();
        } catch (IOException ignored) {
            // best effort
        }
    }
}
