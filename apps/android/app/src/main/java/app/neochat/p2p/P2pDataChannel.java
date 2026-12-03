package app.neochat.p2p;

import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.nio.ByteBuffer;
import java.util.ArrayDeque;
import java.util.UUID;
import org.webrtc.DataChannel;
import org.webrtc.PeerConnection;

/**
 * File-only binary channel for one previously accepted, authenticated transfer.
 * The owner supplies a separate PeerConnection and an E2EE-confirmed transfer
 * ID and expected ciphertext size. Nothing here opens a connection or a file.
 */
public final class P2pDataChannel implements DataChannel.Observer, AutoCloseable {
    public static final int FRAME_BYTES = 16 * 1024;
    private static final int MAX_QUEUED_FRAMES = 16;
    private static final long MAX_QUEUED_BYTES = MAX_QUEUED_FRAMES * FRAME_BYTES;
    private static final long MAX_CIPHERTEXT_BYTES = (32L << 30) + (8L << 20);
    // V2 adds receiver-issued sliding-window credits; v1 peers never see v2 ciphertext.
    private static final String PREFIX = "neochat.p2p-file-v2.";
    private static final int CREDIT_BYTES = Long.BYTES;

    @FunctionalInterface
    public interface CiphertextSink {
        void writeFrame(byte[] frame) throws IOException;
    }

    private final DataChannel channel;
    private final boolean sender;
    private final long expected;
    // Written by the worker (receiver) or callback (sender), read under this monitor.
    private long creditLimit;
    private long offered;
    private long transferred;
    private final ArrayDeque<byte[]> inbox = new ArrayDeque<>(MAX_QUEUED_FRAMES);
    private boolean failed;
    private boolean closed;
    private boolean changed;

    /** Negotiate this channel on a file-only PC, after E2EE acceptance. */
    public static DataChannel createOutgoing(PeerConnection peer, UUID acceptedId) {
        DataChannel.Init config = new DataChannel.Init();
        config.ordered = true;
        config.maxRetransmitTimeMs = -1;
        config.maxRetransmits = -1;
        return peer.createDataChannel(label(acceptedId), config);
    }

    private static String label(UUID id) {
        if (id == null || (id.getMostSignificantBits() == 0 && id.getLeastSignificantBits() == 0)) {
            throw new IllegalArgumentException("Invalid accepted transfer ID");
        }
        return PREFIX + id;
    }

    /**
     * Attach one direction after the caller validates both distinct device IDs
     * on the authenticated offer and acceptance. On success takes ownership of
     * channel. On failure, the caller still owns it.
     */
    public P2pDataChannel(DataChannel channel, UUID acceptedId, long expected, boolean sender) {
        if (expected < 16 || expected > MAX_CIPHERTEXT_BYTES || !label(acceptedId).equals(channel.label())) {
            throw new IllegalArgumentException("Wrong accepted file channel or size");
        }
        this.channel = channel;
        this.sender = sender;
        this.expected = expected;
        channel.registerObserver(this);
    }

    /** Single worker only, not a WebRTC callback or the UI thread. */
    public boolean sendAvailable(InputStream ciphertext) throws IOException {
        if (!sender) throw new IllegalStateException("Receive-only channel");
        checkHealthy();
        if (transferred == expected) return channel.bufferedAmount() == 0;
        DataChannel.State state = channel.state();
        if (state == DataChannel.State.CONNECTING) return false;
        if (state != DataChannel.State.OPEN) throw failure("P2P file channel closed");
        try {
            for (int i = 0; i < MAX_QUEUED_FRAMES && transferred < expected; i++) {
                checkHealthy();
                int n = (int) Math.min(FRAME_BYTES, expected - transferred);
                synchronized (this) {
                    if (transferred + n > creditLimit) break;
                }
                if (channel.bufferedAmount() > MAX_QUEUED_BYTES - n) break;

                byte[] frame = new byte[n];
                for (int offset = 0; offset < n;) {
                    int read = ciphertext.read(frame, offset, n - offset);
                    if (read <= 0) throw new EOFException("P2P ciphertext source ended early");
                    offset += read;
                }
                if (transferred + n == expected && ciphertext.read() != -1) {
                    throw failure("P2P ciphertext source exceeds expected length");
                }
                if (!channel.send(new DataChannel.Buffer(ByteBuffer.wrap(frame), true))) {
                    throw failure("Could not send P2P file frame");
                }
                transferred += n;
            }
        } catch (IOException error) {
            fail();
            throw error;
        }
        // Local drain is not delivery. Await the receiver's E2EE completion receipt.
        return transferred == expected && channel.bufferedAmount() == 0;
    }

    /**
     * Single worker only. True means the expected bytes reached the sink, not
     * that they authenticated. The owner must finalize its Rust receiver
     * before publishing any file or sending a completion receipt.
     */
    public boolean receiveAvailable(CiphertextSink sink) throws IOException {
        if (sender) throw new IllegalStateException("Send-only channel");
        grantCredit();
        for (int i = 0; i < MAX_QUEUED_FRAMES; i++) {
            byte[] frame;
            synchronized (this) {
                checkHealthy();
                frame = inbox.pollFirst();
            }
            if (frame == null) break;
            try {
                sink.writeFrame(frame);
            } catch (IOException error) {
                fail();
                throw error;
            }
            transferred += frame.length;
        }
        checkHealthy();
        if (transferred == expected) return true;
        grantCredit();
        DataChannel.State state = channel.state();
        synchronized (this) {
            // Frames queued before a closing notification are still usable.
            if (inbox.isEmpty() && (state == DataChannel.State.CLOSING || state == DataChannel.State.CLOSED)) {
                throw failure("P2P file channel ended before the file arrived");
            }
        }
        return false;
    }

    /** Grant only bytes we can hold while the worker is off the callback thread. */
    private void grantCredit() throws IOException {
        if (channel.state() != DataChannel.State.OPEN) return;
        long next = Math.min(expected, transferred + MAX_QUEUED_BYTES);
        synchronized (this) {
            checkHealthy();
            if (next == creditLimit) return;
            creditLimit = next;
        }
        byte[] bytes = ByteBuffer.allocate(CREDIT_BYTES).putLong(next).array();
        if (!channel.send(new DataChannel.Buffer(ByteBuffer.wrap(bytes), true))) {
            throw failure("Could not send P2P receive credit");
        }
    }

    /** Monotonic ciphertext progress. Single worker only. */
    long transferredBytes() { return transferred; }

    /** Wait for observer activity without a busy loop. Single worker only. */
    public synchronized void awaitProgress(long timeoutMillis) throws IOException, InterruptedException {
        if (timeoutMillis <= 0) throw new IllegalArgumentException("Timeout must be finite and positive");
        checkHealthy();
        if (!changed && inbox.isEmpty()) wait(timeoutMillis);
        changed = false;
        checkHealthy();
    }

    @Override public synchronized void onBufferedAmountChange(long previous) { wake(); }
    @Override public synchronized void onStateChange() { wake(); }

    @Override public synchronized void onMessage(DataChannel.Buffer buffer) {
        if (closed || failed) return;
        int n = buffer.data.remaining();
        if (sender) {
            if (!buffer.binary || n != CREDIT_BYTES) {
                fail();
                return;
            }
            long next = buffer.data.duplicate().getLong();
            // The ordered reliable channel must not replay or reduce a credit.
            if (next <= creditLimit || next > expected) {
                fail();
                return;
            }
            creditLimit = next;
            wake();
            return;
        }
        // Canonical frame sizes make a byte grant an exact bound on queue entries.
        if (!buffer.binary || n == 0 || n != Math.min(FRAME_BYTES, expected - offered)
                || n > creditLimit - offered || inbox.size() >= MAX_QUEUED_FRAMES) {
            fail();
            return;
        }
        // WebRTC owns the backing ByteBuffer; copy before returning to JNI.
        byte[] frame = new byte[n];
        buffer.data.duplicate().get(frame);
        offered += n;
        inbox.addLast(frame);
        wake();
    }

    private synchronized IOException failure(String message) {
        fail();
        return new IOException(message);
    }

    synchronized void abort() { fail(); }

    private synchronized void fail() {
        failed = true;
        inbox.clear();
        wake();
    }

    private synchronized void checkHealthy() throws IOException {
        if (closed || failed) throw new IOException("P2P file channel stopped");
    }

    private void wake() {
        changed = true;
        notifyAll();
    }

    /** Single worker only; never dispose a channel from an observer callback. */
    @Override public void close() {
        synchronized (this) {
            if (closed) return;
            closed = true;
            inbox.clear();
            wake();
        }
        channel.unregisterObserver();
        try {
            channel.close();
        } finally {
            channel.dispose();
        }
    }
}