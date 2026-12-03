package app.neochat.ui

import android.content.Context
import app.neochat.p2p.NeoRtcInit
import app.neochat.p2p.P2pFilePeer
import app.neochat.p2p.P2pStagingTransfer
import org.webrtc.PeerConnectionFactory
import java.io.File
import java.util.UUID
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/** Real Android JNI/WebRTC, with two peers on one device and no server or audio track. */
internal fun checkP2pLoopback(context: Context) {
    NeoRtcInit.ensure(context)
    val factory = PeerConnectionFactory.builder().createPeerConnectionFactory()
    val senderThread = Executors.newSingleThreadExecutor()
    val receiverThread = Executors.newSingleThreadExecutor()
    val input = File.createTempFile("p2p-loop-out", ".stage", context.cacheDir)
    val output = File.createTempFile("p2p-loop-in", ".stage", context.cacheDir)
    val fixture = ByteArray(1024 * 1024 + 19) { ((it / 137) xor it xor (it shr 8)).toByte() }
    val id = UUID.randomUUID()
    var sender: P2pFilePeer? = null
    var receiver: P2pFilePeer? = null
    try {
        input.writeBytes(fixture)
        val out = senderThread.submit(Callable { P2pFilePeer(factory, emptyList(), id, true) }).get(10, TimeUnit.SECONDS)
        sender = out
        val inc = receiverThread.submit(Callable { P2pFilePeer(factory, emptyList(), id, false) }).get(10, TimeUnit.SECONDS)
        receiver = inc
        val offer = senderThread.submit(Callable { out.offer(fixture.size.toLong()) }).get(35, TimeUnit.SECONDS)
        val answer = receiverThread.submit(Callable { inc.answer(offer) }).get(35, TimeUnit.SECONDS)
        senderThread.submit { out.applyAnswer(answer) }.get(15, TimeUnit.SECONDS)
        val receiving = receiverThread.submit {
            P2pStagingTransfer.receive(inc.fileChannel(fixture.size.toLong()), output) { false }
        }
        val sending = senderThread.submit {
            P2pStagingTransfer.send(out.fileChannel(fixture.size.toLong()), input) { false }
        }
        receiving.get(40, TimeUnit.SECONDS)
        sending.get(40, TimeUnit.SECONDS)
        check(output.readBytes().contentEquals(fixture)) { "Android P2P loopback ciphertext changed" }
    } finally {
        try {
            val closeOut = senderThread.submit { sender?.close() }
            val closeIn = receiverThread.submit { receiver?.close() }
            closeOut.get(40, TimeUnit.SECONDS)
            closeIn.get(40, TimeUnit.SECONDS)
        } finally {
            senderThread.shutdownNow()
            receiverThread.shutdownNow()
            factory.dispose()
            input.delete()
            output.delete()
        }
    }
}
