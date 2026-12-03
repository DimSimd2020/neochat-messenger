package app.neochat.p2p;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InterruptedIOException;
import java.nio.file.Files;
import java.nio.file.LinkOption;
import java.util.concurrent.TimeUnit;
import java.util.function.BooleanSupplier;

/**
 * Pumps private ciphertext staging files produced by the Rust core. Use one
 * dedicated background worker and retain the core staging owner until return.
 * Neither local send completion nor receiver byte count is a delivery receipt.
 */
public final class P2pStagingTransfer {
    private static final long POLL_MS = 250;
    private static final long IDLE_NS = TimeUnit.SECONDS.toNanos(25);

    private P2pStagingTransfer() {}

    public static void send(P2pDataChannel channel, File privateCiphertext, BooleanSupplier canceled)
            throws IOException, InterruptedException {
        requireStage(privateCiphertext);
        try (FileInputStream source = new FileInputStream(privateCiphertext)) {
            pump(channel, () -> channel.sendAvailable(source), canceled);
        }
    }

    /** Return after closing the writer so Rust can authenticate exactly what it reads. */
    public static void receive(P2pDataChannel channel, File privateCiphertext, BooleanSupplier canceled)
            throws IOException, InterruptedException {
        requireStage(privateCiphertext);
        if (privateCiphertext.length() != 0) throw new IOException("P2P ciphertext staging is not empty");
        try (FileOutputStream sink = new FileOutputStream(privateCiphertext, false)) {
            pump(channel, () -> channel.receiveAvailable(sink::write), canceled);
        }
    }

    private static void requireStage(File file) throws IOException {
        // Paths come from Rust's app-private temporary directory, not the peer.
        if (!Files.isRegularFile(file.toPath(), LinkOption.NOFOLLOW_LINKS)) {
            throw new IOException("P2P ciphertext staging is missing");
        }
    }

    private static void pump(P2pDataChannel channel, Step step, BooleanSupplier canceled)
            throws IOException, InterruptedException {
        long progress = channel.transferredBytes();
        long last = System.nanoTime();
        try {
            while (true) {
                if (canceled.getAsBoolean()) throw new InterruptedIOException("P2P transfer canceled");
                if (step.run()) {
                    if (canceled.getAsBoolean()) throw new InterruptedIOException("P2P transfer canceled");
                    return;
                }
                long now = System.nanoTime();
                long count = channel.transferredBytes();
                if (count != progress) {
                    progress = count;
                    last = now;
                } else if (now - last >= IDLE_NS) {
                    throw new IOException("P2P transfer stopped making progress");
                }
                channel.awaitProgress(POLL_MS);
            }
        } catch (IOException | InterruptedException error) {
            channel.abort();
            throw error;
        }
    }

    @FunctionalInterface
    private interface Step { boolean run() throws IOException; }
}
