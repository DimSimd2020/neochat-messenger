package app.neochat.p2p;

import java.io.IOException;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import org.webrtc.DataChannel;
import org.webrtc.IceCandidate;
import org.webrtc.MediaConstraints;
import org.webrtc.MediaStream;
import org.webrtc.PeerConnection;
import org.webrtc.PeerConnectionFactory;
import org.webrtc.SdpObserver;
import org.webrtc.SessionDescription;

/**
 * One file-only connection. The caller must enforce authenticated SDP signaling
 * and explicit acceptance before allowing ciphertext to flow. Public methods run on
 * one dedicated worker; no microphone, camera, media transceiver or call slot.
 */
public final class P2pFilePeer implements AutoCloseable {
    private static final long SDP_TIMEOUT_MS = 10_000;
    private static final long CHANNEL_TIMEOUT_MS = 25_000;
    private static final int MAX_SDP_BYTES = 24 * 1024;
    private static final ExecutorService REJECT_CHANNEL = Executors.newSingleThreadExecutor(r -> {
        Thread thread = new Thread(r, "neochat-p2p-reject");
        thread.setDaemon(true);
        return thread;
    });
    private final UUID id;
    private final boolean sender;
    private final PeerConnection peer;
    private final CountDownLatch gathering = new CountDownLatch(1);
    private final CountDownLatch incoming = new CountDownLatch(1);
    private DataChannel raw;
    private volatile P2pDataChannel channel;
    private boolean closed;
    private boolean started;
    private boolean remoteSet;
    private volatile boolean failed;

    public P2pFilePeer(PeerConnectionFactory factory, List<PeerConnection.IceServer> ice, UUID id, boolean sender)
            throws IOException {
        if (id == null || id.equals(new UUID(0, 0))) throw new IllegalArgumentException("Invalid P2P ID");
        this.id = id;
        this.sender = sender;
        PeerConnection.RTCConfiguration config = new PeerConnection.RTCConfiguration(ice);
        config.sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN;
        config.bundlePolicy = PeerConnection.BundlePolicy.MAXBUNDLE;
        config.continualGatheringPolicy = PeerConnection.ContinualGatheringPolicy.GATHER_ONCE;
        peer = factory.createPeerConnection(config, new Callbacks());
        if (peer == null) throw new IOException("Could not create P2P file connection");
    }

    /** Create an offer once. No payload can flow before the authenticated answer and receive credit. */
    public String offer(long ciphertextSize) throws IOException, InterruptedException {
        if (!sender || started) throw new IOException("Invalid P2P offer phase");
        checkHealthy();
        started = true;
        raw = P2pDataChannel.createOutgoing(peer, id);
        if (raw == null) throw new IOException("Could not create P2P file channel");
        channel = new P2pDataChannel(raw, id, ciphertextSize, true);
        raw = null;
        return localDescription(true);
    }

    /** Create an answer after receiving the authenticated file-only offer. */
    public String answer(String remoteOffer) throws IOException, InterruptedException {
        if (sender || started) throw new IOException("Invalid P2P answer phase");
        checkHealthy();
        started = true;
        remoteDescription(SessionDescription.Type.OFFER, remoteOffer);
        return localDescription(false);
    }

    public void applyAnswer(String remoteAnswer) throws IOException, InterruptedException {
        if (!sender || !started || remoteSet) throw new IOException("Invalid P2P remote answer phase");
        checkHealthy();
        remoteDescription(SessionDescription.Type.ANSWER, remoteAnswer);
    }

    /** Channel still belongs to this peer. The caller runs the bounded file loop. */
    public P2pDataChannel fileChannel(long ciphertextSize) throws IOException, InterruptedException {
        if (!remoteSet) throw new IOException("P2P file negotiation is incomplete");
        checkHealthy();
        if (channel != null) return channel;
        if (!incoming.await(CHANNEL_TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
            throw new IOException("P2P file channel timed out");
        }
        checkHealthy();
        DataChannel selected;
        synchronized (this) {
            selected = raw;
        }
        if (selected == null) throw new IOException("P2P file channel missing");
        // Attach on the worker, not inside the native callback. A sender cannot
        // transmit file bytes until this observer sends the first credit.
        synchronized (this) {
            checkHealthy();
        }
        channel = new P2pDataChannel(selected, id, ciphertextSize, false);
        synchronized (this) {
            raw = null;
            checkHealthy();
        }
        return channel;
    }

    private String localDescription(boolean offer) throws IOException, InterruptedException {
        SdpResult created = new SdpResult(true);
        if (offer) peer.createOffer(created, new MediaConstraints());
        else peer.createAnswer(created, new MediaConstraints());
        created.await();
        checkHealthy();
        SdpResult set = new SdpResult(false);
        peer.setLocalDescription(set, created.value);
        set.await();
        if (peer.iceGatheringState() != PeerConnection.IceGatheringState.COMPLETE
                && !gathering.await(SDP_TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
            // Non-trickle: incomplete candidates cannot be added once sent.
            throw new IOException("P2P ICE gathering timed out");
        }
        checkHealthy();
        SessionDescription local = peer.getLocalDescription();
        if (local == null || !isFileOnlySdp(local.description)) {
            throw new IOException("Invalid local P2P file description");
        }
        return local.description;
    }

    private void remoteDescription(SessionDescription.Type type, String sdp)
            throws IOException, InterruptedException {
        if (!isFileOnlySdp(sdp)) throw new IOException("Invalid remote P2P file description");
        SdpResult set = new SdpResult(false);
        peer.setRemoteDescription(set, new SessionDescription(type, sdp));
        set.await();
        checkHealthy();
        remoteSet = true;
    }

    static boolean isFileOnlySdp(String sdp) {
        if (sdp == null || sdp.isEmpty() || sdp.length() > MAX_SDP_BYTES
                || sdp.indexOf('\0') >= 0) return false;
        int media = 0;
        for (String line : sdp.split("\\r?\\n")) {
            for (int i = 0; i < line.length(); i++) {
                char c = line.charAt(i);
                if (c < 32 || c > 126) return false;
            }
            if (!line.startsWith("m=")) continue;
            if (++media != 1
                    || !line.matches("m=application [1-9][0-9]{0,4} UDP/DTLS/SCTP webrtc-datachannel")) {
                return false;
            }
        }
        return media == 1;
    }

    private void checkHealthy() throws IOException {
        if (closed || failed) throw new IOException("P2P file connection stopped");
    }

    private void fail() {
        failed = true;
        P2pDataChannel current = channel;
        if (current != null) current.abort();
        incoming.countDown();
        gathering.countDown();
    }

    private final class Callbacks implements PeerConnection.Observer {
        private boolean seenChannel;
        @Override public void onSignalingChange(PeerConnection.SignalingState state) {}
        @Override public void onIceConnectionChange(PeerConnection.IceConnectionState state) {
            if (state == PeerConnection.IceConnectionState.FAILED) fail();
        }
        @Override public void onIceConnectionReceivingChange(boolean receiving) {}
        @Override public void onIceGatheringChange(PeerConnection.IceGatheringState state) {
            if (state == PeerConnection.IceGatheringState.COMPLETE) gathering.countDown();
        }
        @Override public void onIceCandidate(IceCandidate candidate) {}
        @Override public void onIceCandidatesRemoved(IceCandidate[] candidates) {}
        @Override public void onAddStream(MediaStream stream) { fail(); }
        @Override public void onRemoveStream(MediaStream stream) {}
        @Override public void onDataChannel(DataChannel opened) {
            synchronized (P2pFilePeer.this) {
                if (closed || sender || seenChannel) {
                    fail();
                    // Native calls on an arriving object must not run inside
                    // the WebRTC observer callback.
                    REJECT_CHANNEL.execute(() -> dispose(opened));
                    return;
                }
                seenChannel = true;
                raw = opened;
            }
            incoming.countDown();
        }
        @Override public void onRenegotiationNeeded() {}
    }

    private static final class SdpResult implements SdpObserver {
        private final CountDownLatch done = new CountDownLatch(1);
        private final boolean create;
        private SessionDescription value;
        private boolean success;

        SdpResult(boolean create) { this.create = create; }
        @Override public void onCreateSuccess(SessionDescription result) {
            value = result;
            success = create && result != null;
            done.countDown();
        }
        @Override public void onSetSuccess() {
            success = !create;
            done.countDown();
        }
        @Override public void onCreateFailure(String error) { done.countDown(); }
        @Override public void onSetFailure(String error) { done.countDown(); }
        void await() throws IOException, InterruptedException {
            if (!done.await(SDP_TIMEOUT_MS, TimeUnit.MILLISECONDS) || !success) {
                // Raw SDK diagnostics may include authenticated SDP. Do not retain them.
                throw new IOException("P2P file description was rejected or timed out");
            }
        }
    }

    private static void dispose(DataChannel raw) {
        try { raw.close(); } finally { raw.dispose(); }
    }

    @Override public void close() {
        DataChannel unattached;
        synchronized (this) {
            if (closed) return;
            closed = true;
            unattached = raw;
            raw = null;
        }
        try {
            if (channel != null) channel.close();
            if (unattached != null) dispose(unattached);
        } finally {
            peer.dispose();
        }
    }
}
