package app.neochat.p2p

import android.app.Activity
import android.app.AlertDialog
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.text.format.Formatter
import app.neochat.core.CoreClient
import app.neochat.ui.AppLock
import app.neochat.ui.MainActivity
import app.neochat.ui.pickOf
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import java.io.File
import java.io.IOException
import java.util.UUID
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/** Global SDK initialization shared with calls; connections and factories stay separate. */
internal object NeoRtcInit {
    @Synchronized fun ensure(context: Context) {
        if (ready) return
        PeerConnectionFactory.initialize(
            PeerConnectionFactory.InitializationOptions.builder(context.applicationContext).createInitializationOptions()
        )
        ready = true
    }

    private var ready = false
}

/** One foreground offer flow per activity. Core owns the account-bound transfer and temp files. */
class P2pActivityController(private val act: MainActivity) {
    private companion object {
        const val FILE_LIMIT = 32L shl 30
        const val OFFER_MS = 45_000L
        const val RECEIPT_MS = 90_000L
    }

    private class Session(
        val account: String,
        val generation: Long,
        val conversation: String,
        val name: String,
        val incoming: JSONObject? = null,
    ) {
        @Volatile var canceled = false
        @Volatile var id = incoming?.optString("id").orEmpty()
        var negotiated = false         // Main thread only
        var shown = false              // Main thread only
        var verified: JSONObject? = null // Main thread only
        var savePrompt = false          // Main thread only
        var pickingDestination = false  // Main thread only
        var peer: P2pFilePeer? = null  // Worker only
    }

    private val worker = Executors.newSingleThreadExecutor { Thread(it, "neochat-p2p") }
    private val main = Handler(Looper.getMainLooper())
    private var factory: PeerConnectionFactory? = null // Worker only
    private var active: Session? = null               // Main thread only
    private var dialog: AlertDialog? = null
    private var resumed = false
    private var destroyed = false

    fun pick(conversationId: String) {
        val account = CoreClient.accountId
        val generation = CoreClient.accountGeneration
        if (active != null) return act.toast("Уже идёт передача P2P", "Отменить") {
            active?.let { end(it, "p2p_cancel") }
        }
        if (account.isEmpty()) return
        val picker = Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
        act.startForResult(picker) { code, data ->
            val uri = data?.data
            if (code != Activity.RESULT_OK || uri == null || !current(account, generation) || active != null) {
                return@startForResult
            }
            val q = JSONObject().put("_account_id", account).put("conversation_id", conversationId)
            CoreClient.call("p2p_devices", q) { result, error ->
                if (!current(account, generation) || active != null) return@call
                if (error != null) return@call act.toast(error.message)
                val list = result as? JSONArray ?: JSONArray()
                val devices = (0 until list.length()).mapNotNull { list.optJSONObject(it) }
                    .filter { it.optString("device_id").isNotEmpty() }
                if (devices.isEmpty()) return@call act.toast("Нет проверенных устройств для передачи P2P")
                val labels = devices.map {
                    val device = it.optString("device_id")
                    "${platform(it.optString("platform"))} · ${device.takeLast(8)}"
                }.toTypedArray()
                present(AlertDialog.Builder(act)
                    .setTitle("Выберите устройство получателя")
                    .setItems(labels) { _, i ->
                        if (!current(account, generation) || active != null) return@setItems
                        val session = Session(account, generation, conversationId, "Файл")
                        active = session
                        act.toast("Готовлю файл P2P", "Отменить") { if (active === session) end(session, "p2p_cancel") }
                        submit(session) { prepare(session, uri, devices[i].getString("device_id")) }
                    }
                    .setNegativeButton("Отмена", null))
            }
        }
    }

    fun onEvent(event: JSONObject) {
        when (event.optString("type")) {
            "account_selected", "auth_required", "device_revoked" -> {
                active?.let { end(it, "p2p_cancel") }
                dialog?.dismiss()
                return
            }
            "p2p_signal" -> Unit
            else -> return
        }
        val id = event.optString("id")
        if (id.isEmpty()) return
        val session = active
        when (event.optString("op")) {
            "offer" -> {
                if (session?.id == id) return
                val account = CoreClient.accountId.takeIf { it.isNotEmpty() } ?: return
                val conv = event.optString("conversation_id")
                if (conv.isEmpty()) return
                val offered = Session(account, CoreClient.accountGeneration, conv, safeDisplay(event.optString("name")), event)
                if (session != null) {
                    // There is no auto-accept; reject only in the authenticated core slot.
                    worker.execute { runCatching { rpc(offered, "p2p_cancel") } }
                    return
                }
                active = offered
                waitForOffer(offered)
                showIncoming()
            }
            "answer" -> if (session != null && id == session.id && session.incoming == null && !session.negotiated) {
                session.negotiated = true
                submit(session) { transmit(session, event) }
            }
            "verified" -> if (session != null && id == session.id && session.incoming == null && session.negotiated) {
                end(session, "p2p_close")
                if (current(session.account, session.generation)) act.toast("Файл P2P получен и проверен")
            }
            "cancel", "decline", "declined" -> if (session != null && id == session.id) {
                end(session, "p2p_close")
                act.toast("Передача P2P отменена")
            }
        }
    }

    fun resumed() {
        resumed = true
        unlocked()
    }

    fun unlocked() {
        showIncoming()
        showVerified()
    }

    fun paused() {
        resumed = false
        active?.let { s ->
            if (!s.negotiated) s.shown = false
            if (!s.pickingDestination) s.savePrompt = false
        }
        dialog?.dismiss()
    }

    fun destroy() {
        destroyed = true
        dialog?.dismiss()
        active?.let { end(it, "p2p_cancel") }
        worker.execute { factory?.dispose(); factory = null }
        worker.shutdown()
    }

    private fun showIncoming() {
        val s = active ?: return
        val ev = s.incoming ?: return
        if (!resumed || AppLock.locked || s.shown || s.negotiated || !current(s.account, s.generation)) return
        s.shown = true
        val query = JSONObject().put("_account_id", s.account).put("conversation_id", s.conversation)
        CoreClient.call("get_conversation", query) { v, e ->
            if (active !== s || !current(s.account, s.generation)) return@call
            if (!resumed || AppLock.locked) {
                s.shown = false
                return@call
            }
            val sender = (v as? JSONObject)?.optString("title").orEmpty()
            if (e != null || sender.isEmpty()) {
                end(s, "p2p_cancel")
                return@call
            }
            val size = Formatter.formatFileSize(act, ev.optLong("size"))
            val device = ev.optString("device_id").takeLast(8)
            present(AlertDialog.Builder(act)
                .setTitle("Принять P2P-файл?")
                .setMessage("${safeDisplay(sender)} · устройство $device\n${s.name} · $size")
                .setPositiveButton("Принять") { _, _ ->
                    if (active !== s || !current(s.account, s.generation)) return@setPositiveButton
                    s.negotiated = true
                    act.toast("Принимаю файл P2P", "Отменить") { if (active === s) end(s, "p2p_cancel") }
                    submit(s) { receive(s, ev) }
                }
                .setNegativeButton("Отклонить") { _, _ -> if (active === s) end(s, "p2p_cancel") }
                .setOnCancelListener { if (active === s) end(s, "p2p_cancel") })
        }
    }

    private fun prepare(s: Session, uri: Uri, target: String) {
        val name = safeDisplay(act.pickOf(uri).name)
        val dir = File(act.cacheDir, "p2p-source").apply { mkdirs() }
        val cutoff = System.currentTimeMillis() - TimeUnit.DAYS.toMillis(1)
        dir.listFiles()?.filter { it.name.startsWith("p2p-") && it.lastModified() < cutoff }
            ?.forEach { it.delete() }
        val input = File.createTempFile("p2p-", ".stage", dir)
        val prepared = try {
            val stream = act.contentResolver.openInputStream(uri) ?: throw IOException("Не удалось открыть файл")
            stream.use { source -> input.outputStream().use { output ->
                val buffer = ByteArray(64 * 1024)
                var size = 0L
                while (true) {
                    checkActive(s)
                    val count = source.read(buffer)
                    if (count < 0) break
                    size += count
                    if (size > FILE_LIMIT) throw IOException("Файл больше 32 ГиБ")
                    output.write(buffer, 0, count)
                }
            } }
            rpc(s, "p2p_prepare", JSONObject()
                .put("conversation_id", s.conversation).put("device_id", target)
                .put("path", input.absolutePath).put("name", name))
        } finally {
            input.delete()
        }
        s.id = prepared.getString("id")
        checkActive(s)
        val peer = openPeer(prepared.getJSONArray("ice_servers"), s.id, true)
        s.peer = peer
        val sdp = peer.offer(prepared.getLong("ciphertext_size"))
        checkActive(s)
        rpc(s, "p2p_offer", JSONObject().put("sdp", sdp))
        main.post {
            if (active === s && current(s.account, s.generation)) {
                if (!s.negotiated) waitForOffer(s)
                act.toast("Жду согласия на P2P", "Отменить") { if (active === s) end(s, "p2p_cancel") }
            }
        }
    }

    private fun transmit(s: Session, answer: JSONObject) {
        checkActive(s)
        val peer = s.peer ?: throw IOException("Предложение P2P уже закрыто")
        peer.applyAnswer(answer.getString("sdp"))
        val channel = peer.fileChannel(answer.getLong("ciphertext_size"))
        P2pStagingTransfer.send(channel, File(answer.getString("ciphertext_path"))) { !allowed(s) }
        main.post {
            if (active === s && current(s.account, s.generation)) {
                // Transport drain is not an authenticated delivery receipt.
                main.postDelayed({
                    if (active === s) {
                        end(s, "p2p_cancel")
                        if (current(s.account, s.generation)) act.toast("Нет подтверждения получения P2P-файла")
                    }
                }, RECEIPT_MS)
            }
        }
    }

    private fun receive(s: Session, offer: JSONObject) {
        checkActive(s)
        val staged = rpc(s, "p2p_accept")
        val peer = openPeer(staged.getJSONArray("ice_servers"), s.id, false)
        s.peer = peer
        val sdp = peer.answer(offer.getString("sdp"))
        checkActive(s)
        rpc(s, "p2p_answer", JSONObject().put("sdp", sdp))
        val channel = peer.fileChannel(staged.getLong("ciphertext_size"))
        P2pStagingTransfer.receive(channel, File(staged.getString("ciphertext_path"))) { !allowed(s) }
        checkActive(s)
        val verified = rpc(s, "p2p_finish")
        peer.close()
        s.peer = null
        main.post {
            if (active === s && current(s.account, s.generation)) {
                s.verified = verified
                showVerified()
            }
        }
    }

    private fun showVerified() {
        val s = active ?: return
        val verified = s.verified ?: return
        if (!resumed || AppLock.locked || s.savePrompt || s.pickingDestination || !current(s.account, s.generation)) return
        s.savePrompt = true
        val save = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
            .setType("application/octet-stream").putExtra(Intent.EXTRA_TITLE, safeDisplay(verified.optString("name", s.name)))
        present(AlertDialog.Builder(act)
            .setTitle("Файл P2P проверен")
            .setMessage(s.name)
            .setPositiveButton("Сохранить") { _, _ ->
                if (active !== s || !current(s.account, s.generation)) return@setPositiveButton
                s.pickingDestination = true
                act.startForResult(save) { code, data ->
                    if (active !== s || !current(s.account, s.generation)) return@startForResult
                    s.pickingDestination = false
                    val dest = data?.data
                    if (code != Activity.RESULT_OK || dest == null) {
                        end(s, "p2p_close")
                        return@startForResult
                    }
                    submit(s) {
                        val target = act.contentResolver.openOutputStream(dest, "w") ?: throw IOException("Не удалось открыть место сохранения")
                        target.use { sink -> File(verified.getString("path")).inputStream().use { source ->
                            val buffer = ByteArray(64 * 1024)
                            while (true) {
                                checkActive(s)
                                val n = source.read(buffer)
                                if (n < 0) break
                                sink.write(buffer, 0, n)
                            }
                        } }
                        main.post {
                            if (active === s) {
                                end(s, "p2p_close")
                                if (current(s.account, s.generation)) act.toast("P2P-файл сохранён")
                            }
                        }
                    }
                }
            }
            .setNegativeButton("Не сохранять") { _, _ -> if (active === s) end(s, "p2p_close") }
            .setOnCancelListener { if (active === s) end(s, "p2p_close") })
    }

    private fun openPeer(servers: JSONArray, id: String, sender: Boolean): P2pFilePeer {
        NeoRtcInit.ensure(act.applicationContext)
        val f = factory ?: PeerConnectionFactory.builder().createPeerConnectionFactory().also { factory = it }
        val ice = (0 until servers.length()).mapNotNull { servers.optJSONObject(it) }.mapNotNull { server ->
            val array = server.optJSONArray("urls")
            val urls = if (array == null) listOf(server.optString("urls")).filter { it.isNotEmpty() }
            else (0 until array.length()).map { array.optString(it) }.filter { it.isNotEmpty() }
            urls.takeIf { it.isNotEmpty() }?.let {
                PeerConnection.IceServer.builder(it).setUsername(server.optString("username"))
                    .setPassword(server.optString("credential")).createIceServer()
            }
        }
        return P2pFilePeer(f, ice, UUID.fromString(id), sender)
    }

    private fun present(builder: AlertDialog.Builder) {
        dialog?.dismiss()
        dialog = builder.create().also { d ->
            d.setOnDismissListener { if (dialog === d) dialog = null }
            d.window?.addFlags(android.view.WindowManager.LayoutParams.FLAG_SECURE)
            d.show()
        }
    }

    private fun current(account: String, generation: Long) =
        !destroyed && account == CoreClient.accountId && generation == CoreClient.accountGeneration

    private fun allowed(s: Session) = !s.canceled && s.account == CoreClient.accountId && s.generation == CoreClient.accountGeneration

    private fun checkActive(s: Session) { if (!allowed(s)) throw IOException("Передача P2P отменена") }

    private fun waitForOffer(s: Session) {
        main.postDelayed({
            if (active === s && !s.negotiated) {
                end(s, "p2p_cancel")
                if (current(s.account, s.generation)) act.toast("Время ожидания P2P истекло")
            }
        }, OFFER_MS)
    }

    private fun rpc(s: Session, method: String, args: JSONObject = JSONObject()): JSONObject {
        args.put("_account_id", s.account)
        if (s.id.isNotEmpty()) args.put("id", s.id)
        val (output, error) = CoreClient.callBlocking(method, args)
        if (error != null) throw CoreFailure(error.message)
        return output as? JSONObject ?: JSONObject()
    }

    private class CoreFailure(message: String) : IOException(message)

    private fun submit(s: Session, work: () -> Unit) {
        worker.execute {
            try {
                checkActive(s)
                work()
            } catch (e: Exception) {
                main.post {
                    if (active === s) {
                        end(s, "p2p_cancel")
                        if (current(s.account, s.generation)) {
                            act.toast(if (e is CoreFailure) e.message ?: "Не удалось передать P2P-файл" else "Не удалось передать P2P-файл")
                        }
                    }
                }
            }
        }
    }

    private fun end(s: Session, method: String) {
        if (active !== s) return
        active = null
        s.canceled = true
        dialog?.dismiss()
        worker.execute {
            try {
                s.peer?.close()
            } finally {
                s.peer = null
                if (s.id.isNotEmpty()) runCatching { rpc(s, method) }
            }
        }
    }

    private fun platform(value: String): String = when (value.lowercase()) {
        "android" -> "Android"
        "ios" -> "iOS"
        "desktop", "windows", "linux", "macos" -> "Компьютер"
        else -> "Устройство"
    }

    private fun safeDisplay(value: String): String =
        value.filterNot { it.isISOControl() || Character.getType(it) == Character.FORMAT.toInt() }
            .take(160).trim().ifEmpty { "Файл" }
}
