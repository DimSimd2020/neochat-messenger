package app.neochat.p2p;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.UUID;
import org.webrtc.DataChannel;

/** JVM harness: no native WebRTC runtime needed; simulates callbacks from libwebrtc. */
public final class P2pDataChannelCheck {
    private static final UUID ID = UUID.fromString("6cf0d258-30d1-466e-a6e7-dcca639ad6da");
    private static final class Fake extends DataChannel {
        private Observer observer;
        private State state = State.OPEN;
        private long buffered;
        private boolean disposed;
        private boolean drainImmediately;
        private java.util.function.Consumer<byte[]> onSend;
        private final List<byte[]> sent = new ArrayList<>();
        private Fake() { super(0); }
        @Override public String label() { return "neochat.p2p-file-v2." + ID; }
        @Override public void registerObserver(Observer value) { observer = value; }
        @Override public void unregisterObserver() { observer = null; }
        @Override public State state() { return state; }
        @Override public long bufferedAmount() { return buffered; }
        @Override public boolean send(Buffer b) {
            require(b.binary);
            byte[] copy = new byte[b.data.remaining()];
            b.data.get(copy);
            sent.add(copy);
            if (!drainImmediately) buffered += copy.length;
            if (onSend != null) onSend.accept(copy);
            return true;
        }
        @Override public void close() { state = State.CLOSED; }
        @Override public void dispose() { disposed = true; }
        private void inject(byte[] data, boolean binary) { observer.onMessage(new Buffer(ByteBuffer.wrap(data), binary)); }
    }

    private static void require(boolean value) {
        if (!value) throw new AssertionError();
    }
    private static void failure(Throwing body) throws IOException {
        try {
            body.run();
            throw new AssertionError("Expected IOException");
        } catch (IOException expected) {}
    }
    private interface Throwing { void run() throws IOException; }

    public static void main(String[] args) throws IOException, InterruptedException {
        int f = P2pDataChannel.FRAME_BYTES;
        byte[] ciphertext = new byte[35 * f + 15];
        for (int i = 0; i < ciphertext.length; i++) ciphertext[i] = (byte) (i * 13 + i / f);
        Fake out = new Fake();
        Fake in = new Fake();
        try (P2pDataChannel send = new P2pDataChannel(out, ID, ciphertext.length, true);
             P2pDataChannel receive = new P2pDataChannel(in, ID, ciphertext.length, false)) {
            ByteArrayInputStream source = new ByteArrayInputStream(ciphertext);
            ByteArrayOutputStream received = new ByteArrayOutputStream();
            require(!send.sendAvailable(source));
            require(source.available() == ciphertext.length && out.sent.isEmpty());
            require(!receive.receiveAvailable(received::write));
            require(in.sent.size() == 1);
            out.inject(in.sent.remove(0), true);
            out.buffered = 16L * f;
            require(!send.sendAvailable(source));
            require(source.available() == ciphertext.length);
            out.buffered = 0;
            for (int round = 0; round < 3; round++) {
                require(!send.sendAvailable(source)); // Local WebRTC queue still contains the bytes.
                int count = round < 2 ? 16 : 4;
                require(out.sent.size() == count);
                for (byte[] chunk : out.sent) {
                    in.inject(chunk, true);
                    Arrays.fill(chunk, (byte) 0); // WebRTC's buffer is no longer valid.
                }
                out.sent.clear();
                out.buffered = 0;
                require(receive.receiveAvailable(received::write) == (round == 2));
                if (round < 2) {
                    // Local drain alone cannot replenish the receiver's window.
                    require(!send.sendAvailable(source) && out.sent.isEmpty());
                    require(in.sent.size() == 1);
                    out.inject(in.sent.remove(0), true);
                    in.buffered = 0;
                } else {
                    require(in.sent.isEmpty());
                }
            }
            require(Arrays.equals(ciphertext, received.toByteArray()));
            require(send.sendAvailable(source));
        }
        require(out.disposed && in.disposed && out.observer == null && in.observer == null);

        Fake bad = new Fake();
        try (P2pDataChannel receive = new P2pDataChannel(bad, ID, f, false)) {
            bad.inject(new byte[16], false);
            failure(() -> receive.receiveAvailable(x -> { throw new AssertionError(); }));
        }
        Fake overflow = new Fake();
        try (P2pDataChannel receive = new P2pDataChannel(overflow, ID, 32L * f, false)) {
            require(!receive.receiveAvailable(x -> { throw new AssertionError(); }));
            for (int i = 0; i < 17; i++) overflow.inject(new byte[f], true);
            failure(() -> receive.receiveAvailable(x -> { throw new AssertionError(); }));
        }
        Fake truncated = new Fake();
        try (P2pDataChannel receive = new P2pDataChannel(truncated, ID, f, false)) {
            truncated.state = DataChannel.State.CLOSED;
            failure(() -> receive.receiveAvailable(x -> { throw new AssertionError(); }));
        }
        Fake trailing = new Fake();
        try (P2pDataChannel send = new P2pDataChannel(trailing, ID, 16, true)) {
            trailing.inject(ByteBuffer.allocate(Long.BYTES).putLong(16).array(), true);
            failure(() -> send.sendAvailable(new ByteArrayInputStream(new byte[17])));
            require(trailing.sent.isEmpty());
        }
        Fake shortFrame = new Fake();
        try (P2pDataChannel receive = new P2pDataChannel(shortFrame, ID, f, false)) {
            require(!receive.receiveAvailable(x -> { throw new AssertionError(); }));
            shortFrame.inject(new byte[16], true);
            failure(() -> receive.receiveAvailable(x -> { throw new AssertionError(); }));
        }
        Fake replayedCredit = new Fake();
        try (P2pDataChannel send = new P2pDataChannel(replayedCredit, ID, 16, true)) {
            byte[] grant = ByteBuffer.allocate(Long.BYTES).putLong(16).array();
            replayedCredit.inject(grant, true);
            replayedCredit.inject(grant, true);
            failure(() -> send.sendAvailable(new ByteArrayInputStream(new byte[16])));
        }
        String data = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=sctp-port:5000\r\n";
        require(P2pFilePeer.isFileOnlySdp(data));
        require(P2pFilePeer.isFileOnlySdp(data.replace("\r", "")));
        require(!P2pFilePeer.isFileOnlySdp(data + "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n"));
        require(!P2pFilePeer.isFileOnlySdp(data + data));
        require(!P2pFilePeer.isFileOnlySdp(data.replace("UDP/DTLS/SCTP", "RTP/AVP")));
        require(!P2pFilePeer.isFileOnlySdp(data.replace("application 9", "application 0")));
        require(!P2pFilePeer.isFileOnlySdp(data + "a=test\0\r\n"));
        require(!P2pFilePeer.isFileOnlySdp(data + "a=" + "x".repeat(24 * 1024) + "\r\n"));
        Path staging = Files.createTempFile("neochat-p2p-check", ".stage");
        try {
            Fake stagedOut = new Fake();
            stagedOut.drainImmediately = true;
            try (P2pDataChannel sender = new P2pDataChannel(stagedOut, ID, 16, true)) {
                Files.write(staging, new byte[16]);
                stagedOut.inject(ByteBuffer.allocate(Long.BYTES).putLong(16).array(), true);
                P2pStagingTransfer.send(sender, staging.toFile(), () -> false);
                require(stagedOut.sent.size() == 1);
            }
            Files.write(staging, new byte[0]);
            Fake stagedIn = new Fake();
            byte[] expected = {1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 3, 2, 1, 9, 8, 7};
            stagedIn.onSend = grant -> {
                require(ByteBuffer.wrap(grant).getLong() == expected.length);
                stagedIn.inject(expected, true);
            };
            try (P2pDataChannel receiver = new P2pDataChannel(stagedIn, ID, expected.length, false)) {
                P2pStagingTransfer.receive(receiver, staging.toFile(), () -> false);
                require(Arrays.equals(expected, Files.readAllBytes(staging)));
            }
            Files.write(staging, new byte[0]);
            Fake canceled = new Fake();
            try (P2pDataChannel receiver = new P2pDataChannel(canceled, ID, expected.length, false)) {
                try {
                    P2pStagingTransfer.receive(receiver, staging.toFile(), () -> true);
                    throw new AssertionError("Cancellation was ignored");
                } catch (java.io.InterruptedIOException expectedCancel) {
                    require(canceled.sent.isEmpty() && Files.size(staging) == 0);
                }
            }
        } finally {
            Files.deleteIfExists(staging);
        }
        System.out.println("P2pDataChannelCheck passed");
    }
}