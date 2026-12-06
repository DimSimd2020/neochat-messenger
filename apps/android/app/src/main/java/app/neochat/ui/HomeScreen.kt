package app.neochat.ui

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Typeface
import android.text.Editable
import android.text.TextUtils
import android.text.TextWatcher
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.view.animation.AnimationUtils
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import app.neochat.R
import app.neochat.core.CoreClient
import org.json.JSONArray
import org.json.JSONObject
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import kotlin.math.roundToInt

fun formatListTime(ms: Long): String {
    if (ms <= 0) return ""
    val t = Calendar.getInstance().apply { timeInMillis = ms }
    val now = Calendar.getInstance()
    fun day(c: Calendar) = c.get(Calendar.YEAR) * 400 + c.get(Calendar.DAY_OF_YEAR)
    val diff = day(now) - day(t)
    val ru = Locale("ru")
    return when {
        diff == 0 -> SimpleDateFormat("HH:mm", ru).format(Date(ms))
        diff == 1 -> "Вчера"
        diff in 2..6 -> SimpleDateFormat("EE", ru).format(Date(ms)).replaceFirstChar { it.uppercase() }
        else -> SimpleDateFormat("dd.MM.yy", ru).format(Date(ms))
    }
}

fun JSONArray.objects(): List<JSONObject> = List(length()) { getJSONObject(it) }

/** List row: avatar, title, subtitle, optional time, unread badge and warning. */
class ListRow(ctx: Context, avatarDp: Int = 52) : LinearLayout(ctx), Themed {
    val avatar = AvatarView(ctx, avatarDp)
    val title = ctx.label("", 16f, 600)
    val subtitle = ctx.label("", 14f, 400, Theme.Role.MUTED)
    val time = ctx.label("", 12.5f, 400, Theme.Role.MUTED)
    val streak = ctx.label("", 13f, 600).apply { visibility = GONE }
    private val badge = TextView(ctx)
    val check = ImageView(ctx)
    val pin = ImageView(ctx)
    val groupIcon = ImageView(ctx)
    /** What the row shows now, so a recycled row does not pop for another chat's count. */
    var bound = ""
    private var badgeFor = ""
    private var badgeCount = 0

    init {
        orientation = HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        minimumHeight = dp(avatarDp + 20)
        setPadding(dp(12), dp(10), dp(14), dp(10))
        isClickable = true
        isFocusable = true
        background = GlassDrawable(ctx, GlassDrawable.Kind.NONE, ctx.dpf(25), rim = false, selectionTint = true)
        pressFeedback()
        addView(avatar)
        val text = LinearLayout(ctx).apply { orientation = VERTICAL }
        val top = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        title.maxLines = 1
        title.ellipsize = TextUtils.TruncateAt.END
        groupIcon.setImageResource(R.drawable.ic_people)
        groupIcon.visibility = GONE
        groupIcon.importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        top.addView(groupIcon, lp(dp(17), dp(17)).apply { marginEnd = dp(6) })
        top.addView(title, lp(0, WRAP, 1f))
        top.addView(streak, lp(WRAP, WRAP).apply { marginStart = dp(6) })
        pin.setImageResource(R.drawable.ic_pin)
        pin.visibility = GONE
        pin.importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        top.addView(pin, lp(dp(15), dp(15)).apply { marginStart = dp(6) })
        top.addView(time, lp(WRAP, WRAP).apply { marginStart = dp(6) })
        text.addView(top, lp())
        val bottom = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        subtitle.maxLines = 1
        subtitle.ellipsize = TextUtils.TruncateAt.END
        bottom.addView(subtitle, lp(0, WRAP, 1f))
        badge.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f)
        badge.typeface = weightFace(700)
        badge.gravity = Gravity.CENTER
        badge.minWidth = dp(20)
        badge.setPadding(dp(6), 0, dp(6), 0)
        badge.background = GlassDrawable(ctx, GlassDrawable.Kind.ACTION, ctx.dpf(10))
        bottom.addView(badge, lp(WRAP, dp(20)).apply { marginStart = dp(8) })
        text.addView(bottom, lp().apply { topMargin = dp(5) })
        addView(text, lp(0, WRAP, 1f).apply { marginStart = dp(14) })
        check.setImageResource(R.drawable.ic_tick)
        check.visibility = GONE
        addView(check, lp(dp(22), dp(22)).apply { marginStart = dp(10) })
        setBadge(0)
        applyTheme()
    }

    fun setBadge(n: Int, mentions: Int = 0) {
        badge.visibility = if (n > 0) VISIBLE else GONE
        badge.text = (if (mentions > 0) "@ " else "") + if (n > 99) "99+" else n.toString()
        if (n > badgeCount && badgeFor == bound && bound.isNotEmpty()) badge.pop(0.55f, 0.36f, 0.45f)
        badgeFor = bound
        badgeCount = n
    }

    fun setChecked(on: Boolean?) {
        check.visibility = if (on == true) VISIBLE else if (on == false) INVISIBLE else GONE
        isSelected = on == true
    }

    override fun applyTheme() {
        badge.setTextColor(Theme.p.onAccent)
        pin.imageTintList = android.content.res.ColorStateList.valueOf(Theme.p.muted)
        check.imageTintList = android.content.res.ColorStateList.valueOf(Theme.p.accent)
        groupIcon.imageTintList = android.content.res.ColorStateList.valueOf(Theme.p.muted)
    }
}

/** Plain adapter over JSON rows; [bind] fills a [ListRow]. */
class RowAdapter(private val avatarDp: Int = 52, private val bind: (ListRow, JSONObject) -> Unit) : RecyclerView.Adapter<RowAdapter.H>() {
    class H(val row: ListRow) : RecyclerView.ViewHolder(row)

    var rows: List<JSONObject> = emptyList()
        set(v) {
            // Rebinding during a press would cancel the tap; skip identical refreshes.
            if (v.size == field.size && v.indices.all { v[it].toString() == field[it].toString() }) return
            field = v
            @Suppress("NotifyDataSetChanged")
            notifyDataSetChanged()
        }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int) =
        H(ListRow(parent.context, avatarDp).apply { layoutParams = RecyclerView.LayoutParams(MATCH, WRAP) })

    override fun getItemCount() = rows.size
    override fun onBindViewHolder(h: H, i: Int) = bind(h.row, rows[i])
}

/** Main screen: chats, contacts and profile behind a compact glass bottom bar. */
class HomeScreen(private val act: MainActivity) : Screen {
    private val ctx: Context = act
    private val root = FrameLayout(ctx)
    override val view: View = root
    override val pageBackground = BackgroundView(ctx)
    /** Background-only source for glass controls that sit inside [stage] (search and filter tabs). */
    private val bgStage = BackdropSource(ctx)
    /** What the glass of the header and of the bar looks through: the background plus pages, down to the edge of the screen. */
    private val stage = BackdropSource(ctx, pageBackground)
    private val column = LinearLayout(ctx)
    private val headerSpace = View(ctx)
    private val header = FrameLayout(ctx)
    private val brandPill = LinearLayout(ctx)
    private val actionsPill = LinearLayout(ctx)
    private val status = ctx.label("", 13.5f, 400, Theme.Role.WARNING)
    private val emailReminder = PillButton(ctx, "Привяжите электронную почту", primary = false)
    private var emailPrompted = false
    private val sections = FrameLayout(ctx)
    private val nav = BottomNav(ctx, listOf(R.drawable.ic_chat to "Чаты", R.drawable.ic_people to "Контакты", R.drawable.ic_profile to "Профиль"))
    private var tab = 0

    // chats
    private val chatsPage = LinearLayout(ctx)
    private val stories = StoryRail(act)
    private val chatSearch = SearchBox(ctx, "Поиск чатов")
    private val filterTabs = BottomNav(ctx, listOf("Все", "Личные", "Группы").map { 0 to it }, textOnly = true)
    private var filter = 0
    private val chatList = RecyclerView(ctx)
    private val chatEmpty = ctx.label("Чатов пока нет. Начните переписку с человеком по его имени пользователя.", 14.5f, 400, Theme.Role.MUTED)
    private var allChats: List<JSONObject> = emptyList()
    private var archiveRow: JSONObject? = null
    private var archiveShown = false
    private val archiveEntry = ListRow(ctx)
    private val archiveIcon = ArchiveIcon { archiveEntry.avatar.postInvalidateOnAnimation() }
    private val archiveHeight = dp(72)
    private val archiveWrap = FrameLayout(ctx)
    private var archiveAnim: ValueAnimator? = null
    private var chatGen = 0
    private val selection = ChatSelection(act) { chatAdapter.notifyDataSetChanged() }
    private val chatAdapter: RowAdapter = RowAdapter { row, c -> bindChatRow(act, row, c); selection.bind(row, c) }
    private var presenceAt = 0L
    private val typing: (String) -> Unit = { conv -> if (allChats.any { it.str("id") == conv }) chatAdapter.notifyDataSetChanged() }

    // contacts
    private val contactsPage = LinearLayout(ctx)
    private val contactSearch = SearchBox(ctx, "Поиск контактов")
    private val contactList = RecyclerView(ctx)
    private val contactEmpty = ctx.label("", 14.5f, 400, Theme.Role.MUTED)
    private val sortLabel = ctx.label("Имя А–Я", 14f, 600)
    private var sort = "name-asc"
    private var contactGen = 0
    private val contactAdapter = RowAdapter(48) { row, c -> bindContact(row, c) }

    // profile and settings
    private val settingsPage = PersonProfilePage(act)
    private val profilePage: View = settingsPage.view

    private val refresh = Runnable { reloadChats(false); reloadContacts(false) }

    init {
        column.orientation = LinearLayout.VERTICAL
        bgStage.addView(pageBackground, FrameLayout.LayoutParams(MATCH, MATCH))
        root.addView(bgStage, FrameLayout.LayoutParams(MATCH, MATCH))
        root.addView(stage, FrameLayout.LayoutParams(MATCH, MATCH))
        // The profile has no room kept for the header: its cover begins at the top of the screen and shows through the glass.
        stage.addView(profilePage, FrameLayout.LayoutParams(MATCH, MATCH))
        stage.addView(column, FrameLayout.LayoutParams(MATCH, MATCH))
        column.addView(headerSpace, lp(MATCH, dp(HEADER)))
        emailReminder.visibility = View.GONE
        emailReminder.setOnClickListener { showEmailBinding(act) }
        column.addView(emailReminder,lp().apply { setMargins(dp(20),0,dp(20),dp(8)) })
        status.visibility = View.GONE
        status.accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        column.addView(status, lp().apply { setMargins(dp(20), dp(2), dp(20), dp(6)) })
        column.addView(sections, lp(MATCH, 0, 1f))
        buildChats()
        buildContacts()
        for ((i, p) in listOf(chatsPage, contactsPage).withIndex()) {
            sections.addView(p, FrameLayout.LayoutParams(MATCH, MATCH))
            p.visibility = if (i == 0) View.VISIBLE else View.GONE
        }
        profilePage.visibility = View.GONE
        buildHeader()
        root.addView(header, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.TOP))
        root.addView(nav, FrameLayout.LayoutParams(dp(292 + 2 * BottomNav.ROOM_X), dp(56 + 2 * BottomNav.ROOM_Y), Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL))
        nav.blurBehind(stage)
        nav.onSelect = { selectTab(it) }
        reloadChats(false)
        reloadContacts(false)
        Typing.listeners += typing
        CoreClient.call("status") { v, _ -> setConnection((v as? JSONObject)?.str("connection") ?: "") }
    }

    private fun dp(v: Int) = ctx.dp(v)

    /**
     * The wordmark and one glass capsule with the actions float over the content. Nothing
     * fills the strip between them, so a page below, the cover of a profile for one, reaches the
     * top of the screen and shows through the glass.
     */
    private fun buildHeader() {
        brandPill.gravity = Gravity.CENTER_VERTICAL
        brandPill.addView(ImageView(ctx).apply { setImageResource(R.drawable.logo); importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO }, lp(dp(28), dp(28)))
        brandPill.addView(ctx.label("NeoChat", 22f, 700).apply { heading() }, lp(WRAP, WRAP).apply { marginStart = dp(10) })
        header.addView(brandPill, FrameLayout.LayoutParams(WRAP, dp(48), Gravity.TOP or Gravity.START).apply { marginStart = dp(16) })
        actionsPill.gravity = Gravity.CENTER_VERTICAL
        actionsPill.background = capsule(actionsPill)
        actionsPill.elevation = ctx.dpf(6)
        val compose = IconButton(ctx, R.drawable.ic_compose, "Новый чат")
        compose.setOnClickListener { Dialogs.newChat(act) }
        actionsPill.addView(compose, lp(dp(48), dp(48)))
        val more = IconButton(ctx, R.drawable.ic_more, "Меню")
        more.setOnClickListener {
            PopupMenu(act, more)
                .add("Выбрать чаты") { allChats.firstOrNull()?.let { selection.begin(it) } }
                .add("Настройки") { nav.select(2); selectTab(2) }
                .add("Мой QR-код") { Qr.showMine(act) }
                .add("Устройства") { Dialogs.devices(act) }
                .show()
        }
        actionsPill.addView(more, lp(dp(48), dp(48)))
        header.addView(actionsPill, FrameLayout.LayoutParams(WRAP, dp(48), Gravity.TOP or Gravity.END).apply { marginEnd = dp(12) })
    }

    private fun capsule(host: View) = GlassDrawable(ctx, radius = ctx.dpf(24)).also {
        it.backdrop = BackdropBlur(stage)
        stage.watch(host)
    }

    private fun list(rv: RecyclerView, adapter: RowAdapter) {
        rv.layoutManager = LinearLayoutManager(ctx)
        rv.adapter = adapter
        rv.itemAnimator = null
        rv.clipToPadding = false
        rv.isVerticalScrollBarEnabled = false
        rv.overScrollMode = View.OVER_SCROLL_IF_CONTENT_SCROLLS
    }

    private fun watch(box: SearchBox, onChange: () -> Unit) {
        box.edit.addTextChangedListener(object : TextWatcher {
            override fun afterTextChanged(s: Editable?) = onChange()
            override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
        })
    }

    // ---- chats ----

    private fun buildChats() {
        chatsPage.orientation = LinearLayout.VERTICAL
        chatsPage.addView(stories, lp(MATCH, WRAP))
        chatSearch.frostGlass(bgStage)
        chatsPage.addView(chatSearch, lp(MATCH, dp(48)).apply { setMargins(dp(16), dp(4), dp(16), 0) })
        watch(chatSearch) { reloadChats(true) }
        val chips = LinearLayout(ctx)
        chips.gravity = Gravity.CENTER_VERTICAL
        filterTabs.blurBehind(bgStage)
        filterTabs.onSelect = { i ->
            filter = i
            applyChats(true)
        }
        chips.addView(filterTabs, lp(0, dp(64), 1f))
        val sortBtn = IconButton(ctx, R.drawable.ic_sort, "Сортировка чатов")
        sortBtn.setOnClickListener {
            val cur = Prefs.of(ctx).getString("chat_sort", "activity")
            val m = PopupMenu(act, sortBtn)
            for ((k, name) in CHAT_SORTS) m.add(name, checked = k == cur) {
                Prefs.of(ctx).edit().putString("chat_sort", k).apply()
                reloadChats(true)
            }
            m.show()
        }
        chips.addView(sortBtn, lp(dp(44), dp(44)))
        // The bar is drawn BAR_INSET_X inside its view, so the row starts that far left of the search box
        // for the two to share an edge; the sort button keeps its place at the end of the row.
        chatsPage.addView(chips, lp().apply { setMargins(dp(16 - BottomNav.BAR_INSET_X), 0, dp(12), dp(4)) })
        list(chatList, chatAdapter)
        androidx.core.view.ViewCompat.addAccessibilityAction(chatList, "Показать архив") { _, _ ->
            chatList.scrollToPosition(0)
            showArchiveEntry(true)
            archiveRow != null
        }
        chatsPage.addView(selection.bar, lp())
        archiveWrap.clipChildren = true
        archiveWrap.addView(archiveEntry, FrameLayout.LayoutParams(MATCH, archiveHeight))
        archiveWrap.visibility = View.GONE
        chatsPage.addView(archiveWrap, lp(MATCH, 0).apply { setMargins(dp(8), 0, dp(8), 0) })
        chatList.addOnItemTouchListener(object : RecyclerView.SimpleOnItemTouchListener() {
            private var x = 0f
            private var y = 0f
            private var fromTop = false
            private var dragging = false
            private var armed = false
            private var crossed = false
            private val slop = android.view.ViewConfiguration.get(ctx).scaledTouchSlop

            private fun pull(e: MotionEvent) {
                val distance = (e.rawY - y - slop).coerceAtLeast(0f) * 0.38f
                val threshold = archiveHeight * 0.85f
                val height = if (distance <= threshold) distance else threshold + (distance - threshold) * 0.12f
                setArchiveHeight(height.toInt().coerceAtMost(archiveHeight - dp(4)))
                archiveIcon.halo.value = (distance / threshold).coerceAtMost(1f)
                if (!armed && distance >= threshold) {
                    armed = true
                    if (!crossed) {
                        crossed = true
                        archiveEntry.replyHaptic()
                        archiveIcon.halo.complete()
                    }
                } else if (distance < threshold) armed = false
            }

            override fun onInterceptTouchEvent(rv: RecyclerView, e: MotionEvent): Boolean {
                if (e.actionMasked == MotionEvent.ACTION_DOWN) {
                    x = e.rawX; y = e.rawY
                    fromTop = !rv.canScrollVertically(-1) && !archiveShown && archiveRow != null && filter == 0 && chatSearch.edit.text.isEmpty()
                    dragging = false
                    armed = false
                    crossed = false
                    if (fromTop) archiveIcon.halo.reset()
                }
                if (e.actionMasked == MotionEvent.ACTION_MOVE && fromTop && !selection.active && e.rawY - y > slop && e.rawY - y > kotlin.math.abs(e.rawX - x) * 1.5f) {
                    dragging = true
                    archiveAnim?.cancel()
                    rv.parent.requestDisallowInterceptTouchEvent(true)
                    pull(e)
                    return true
                }
                return false
            }

            override fun onTouchEvent(rv: RecyclerView, e: MotionEvent) {
                if (!dragging) return
                when (e.actionMasked) {
                    MotionEvent.ACTION_MOVE -> pull(e)
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                        dragging = false
                        fromTop = false
                        showArchiveEntry(e.actionMasked == MotionEvent.ACTION_UP && armed)
                        rv.parent.requestDisallowInterceptTouchEvent(false)
                    }
                }
            }
        })
        // The archive entry belongs to the very top of the list: scrolling down puts it away.
        chatList.addOnScrollListener(object : RecyclerView.OnScrollListener() {
            private var adjusting = false
            override fun onScrolled(rv: RecyclerView, dx: Int, dy: Int) {
                if (dy <= 0 || !archiveShown || adjusting) return
                val consumed = minOf(dy, archiveWrap.layoutParams.height)
                archiveAnim?.cancel()
                setArchiveHeight(archiveWrap.layoutParams.height - consumed)
                if (archiveWrap.layoutParams.height == 0) archiveShown = false
                // The row consumes the scroll first, just like the first item of the list.
                adjusting = true
                rv.scrollBy(0, -consumed)
                adjusting = false
            }
        })
        androidx.recyclerview.widget.ItemTouchHelper(ChatSwipe(act, false, { chatAdapter.rows.getOrNull(it) }, { selection.active }) { reloadChats(false) }).attachToRecyclerView(chatList)
        val holder = FrameLayout(ctx)
        holder.addView(chatList, FrameLayout.LayoutParams(MATCH, MATCH))
        chatEmpty.gravity = Gravity.CENTER
        holder.addView(chatEmpty, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.CENTER).apply { setMargins(dp(32), 0, dp(32), dp(80)) })
        chatsPage.addView(holder, lp(MATCH, 0, 1f))
    }

    private fun reloadChats(animate: Boolean) {
        val gen = ++chatGen
        val q = chatSearch.edit.text.toString()
        val p = JSONObject().put("query", q).put("sort", Prefs.of(ctx).getString("chat_sort", "activity"))
        CoreClient.call("list_conversations", p) { v, e ->
            if (e != null || gen != chatGen) return@call
            allChats = (v as? JSONArray)?.objects() ?: emptyList()
            if (q.isNotEmpty()) {
                archiveRow = null
                return@call applyChats(animate)
            }
            CoreClient.call("list_conversations", JSONObject().put("archived", true)) { av, ae ->
                if (gen != chatGen) return@call
                archiveRow = if (ae == null) archiveSummary((av as? JSONArray)?.objects() ?: emptyList()) else null
                applyChats(animate)
            }
            refreshPresence()
        }
    }

    /** Presence of direct chat partners, at most once a minute; the core caches it for the list. */
    private fun refreshPresence() {
        val now = System.currentTimeMillis()
        if (now - presenceAt < 60_000) return
        presenceAt = now
        val ids = JSONArray(allChats.filter { it.str("kind") == "direct" }.map { it.str("peer_user_id") }.filter { it.isNotEmpty() })
        if (ids.length() == 0) return
        val tz = java.util.TimeZone.getDefault().getOffset(now) / 60_000
        CoreClient.call("presence", JSONObject().put("user_ids", ids).put("tz_offset", tz)) { _, e -> if (e == null) reloadChats(false) }
    }

    private fun applyChats(animate: Boolean) {
        val shown = allChats.filter {
            when (filter) {
                1 -> it.str("kind") == "direct"
                2 -> it.str("kind") == "group" || it.str("kind") == "channel"
                else -> true
            }
        }
        chatAdapter.rows = shown
        archiveRow?.let { bindArchiveRow(act, archiveEntry, archiveIcon) }
        if (filter != 0 || archiveRow == null || chatSearch.edit.text.isNotEmpty()) showArchiveEntry(false)
        val none = allChats.isEmpty() && archiveRow == null && chatSearch.edit.text.isEmpty()
        chatEmpty.visibility = if (none) View.VISIBLE else View.GONE
        if (animate) fadeIn(chatList)
    }

    // ---- contacts ----

    private fun showArchiveEntry(on: Boolean) {
        val visible = on && archiveRow != null && filter == 0 && chatSearch.edit.text.isEmpty()
        val target = if (visible) archiveHeight else 0
        if (archiveShown == visible && archiveWrap.layoutParams.height == target) return
        val opening = visible && !archiveShown
        archiveIcon.halo.value = 0f
        archiveShown = visible
        archiveAnim?.cancel()
        if (visible) archiveWrap.visibility = View.VISIBLE
        val from = archiveWrap.layoutParams.height
        archiveAnim = ValueAnimator.ofInt(from, target).apply {
            duration = Theme.ms(if (opening) 420 else 260)
            interpolator = Theme.surfaceCurve
            addUpdateListener {
                setArchiveHeight(it.animatedValue as Int)
            }
            start()
        }
        if (opening) archiveEntry.pop(0.97f, 0.48f, 0.86f)
    }

    private fun setArchiveHeight(height: Int) {
        archiveWrap.visibility = if (height > 0) View.VISIBLE else View.GONE
        archiveWrap.layoutParams = archiveWrap.layoutParams.apply { this.height = height }
        archiveEntry.translationY = if (Theme.reducedMotion) 0f else (height - archiveHeight) * 0.45f
        archiveIcon.progress = height.toFloat() / archiveHeight
        archiveEntry.avatar.invalidate()
    }

    fun hideArchiveEntry() = showArchiveEntry(false)

    private fun buildContacts() {
        contactsPage.orientation = LinearLayout.VERTICAL
        contactSearch.frostGlass(bgStage)
        contactsPage.addView(contactSearch, lp(MATCH, dp(48)).apply { setMargins(dp(16), dp(4), dp(16), 0) })
        watch(contactSearch) { reloadContacts(true) }
        val scanQr = IconButton(ctx, R.drawable.ic_qr, "Добавить по QR-коду", glass = true)
        scanQr.frostGlass(bgStage)
        scanQr.setOnClickListener { Qr.scanContact(act) }
        val searchRow = contactsPage.getChildAt(0)
        contactsPage.removeView(searchRow)
        val sr = LinearLayout(ctx).apply { gravity = Gravity.CENTER_VERTICAL }
        sr.addView(searchRow, lp(0, dp(48), 1f))
        sr.addView(scanQr, lp(dp(48), dp(48)).apply { marginStart = dp(8) })
        contactsPage.addView(sr, lp().apply { setMargins(dp(16), dp(4), dp(16), 0) })
        val actions = LinearLayout(ctx)
        val add = PillButton(ctx, "Новый контакт", primary = false, icon = R.drawable.ic_person_add)
        add.setOnClickListener { Dialogs.newContact(act) }
        val calls = PillButton(ctx, "Недавние звонки", primary = false, icon = R.drawable.ic_call_history)
        calls.setOnClickListener { Dialogs.recentCalls(act) }
        actions.addView(add, lp(0, WRAP, 1f).apply { marginEnd = dp(5) })
        actions.addView(calls, lp(0, WRAP, 1f).apply { marginStart = dp(5) })
        contactsPage.addView(actions, lp().apply { setMargins(dp(16), dp(14), dp(16), 0) })
        contactsPage.addView(Divider(ctx), lp(MATCH, dp(1)).apply { setMargins(dp(20), dp(18), dp(20), 0) })
        val sortRow = LinearLayout(ctx).apply {
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = dp(48)
            isClickable = true
            isFocusable = true
            contentDescription = "Сортировать по"
        }
        sortRow.addView(ctx.label("Сортировать по", 14f, 400, Theme.Role.MUTED))
        sortRow.addView(sortLabel, lp(WRAP, WRAP).apply { marginStart = dp(6) })
        sortRow.addView(View(ctx), lp(0, 1, 1f))
        val dots = IconButton(ctx, R.drawable.ic_more, "Порядок сортировки").apply { setPadding(dp(15), dp(15), dp(15), dp(15)) }
        sortRow.addView(dots, lp(dp(48), dp(48)))
        val openSort = {
            val m = PopupMenu(act, dots)
            for ((k, name) in SORTS) m.add(name, checked = k == sort) {
                sort = k
                sortLabel.text = name
                reloadContacts(true)
            }
            m.show()
        }
        dots.setOnClickListener { openSort() }
        sortRow.setOnClickListener { openSort() }
        contactsPage.addView(sortRow, lp().apply { setMargins(dp(20), dp(4), dp(8), 0) })
        list(contactList, contactAdapter)
        val holder = FrameLayout(ctx)
        holder.addView(contactList, FrameLayout.LayoutParams(MATCH, MATCH))
        contactEmpty.gravity = Gravity.CENTER
        holder.addView(contactEmpty, FrameLayout.LayoutParams(MATCH, WRAP, Gravity.CENTER).apply { setMargins(dp(32), 0, dp(32), dp(80)) })
        contactsPage.addView(holder, lp(MATCH, 0, 1f))
    }

    private fun reloadContacts(animate: Boolean) {
        val gen = ++contactGen
        val q = contactSearch.edit.text.toString()
        CoreClient.call("list_contacts", JSONObject().put("query", q).put("sort", sort)) { v, e ->
            if (e != null || gen != contactGen) return@call
            val rows = (v as? JSONArray)?.objects() ?: emptyList()
            contactAdapter.rows = rows
            contactEmpty.text = if (q.isEmpty()) "Контактов пока нет. Добавьте человека по его точному имени пользователя." else "Никого не нашли по этому запросу."
            contactEmpty.visibility = if (rows.isEmpty()) View.VISIBLE else View.GONE
            if (animate) fadeIn(contactList)
        }
    }

    private fun bindContact(row: ListRow, c: JSONObject) {
        val name = c.str("display_name")
        row.avatar.set(name, c.str("user_id"), c.str("avatar_path"))
        row.title.organizationName(name, c.str("user_id"))
        if (c.optBoolean("key_changed")) {
            row.subtitle.organizationName("Ключ изменился — сверьте код", "")
            row.subtitle.role(Theme.Role.WARNING)
        } else {
            row.subtitle.organizationName("@" + c.str("username"), c.str("user_id"))
            row.subtitle.role(Theme.Role.MUTED)
        }
        row.time.text = ""
        row.setBadge(0)
        row.contentDescription = "$name, ${row.subtitle.text}"
        row.setOnClickListener { openDirect(c.str("user_id")) }
    }

    private fun openDirect(uid: String) {
        CoreClient.call("open_direct", JSONObject().put("user_id", uid)) { v, e ->
            if (e != null) return@call act.toast(e.message)
            act.openChat((v as JSONObject).str("id"))
        }
    }

    // ---- navigation ----

    private fun selectTab(i: Int) {
        if (i == tab) return
        val pages = listOf(chatsPage, contactsPage, profilePage)
        val from = pages[tab]
        val to = pages[i]
        val dir = if (i > tab) 1 else -1
        tab = i
        (act.currentFocus)?.clearFocus()
        from.animate().cancel()
        to.animate().cancel()
        from.stopSprings(Prop.X)
        if (Theme.reducedMotion) {
            from.visibility = View.GONE
            to.visibility = View.VISIBLE
            to.alpha = 1f
            to.translationX = 0f
            return
        }
        val shift = ctx.dpf(32) * dir
        from.animate().alpha(0f).translationX(-shift / 2).setDuration(160).setInterpolator(Theme.surfaceCurve).withEndAction {
            from.visibility = View.GONE
            from.alpha = 1f
            from.translationX = 0f
        }.start()
        to.visibility = View.VISIBLE
        to.alpha = 0f
        if (!to.spring(Prop.X).running) to.translationX = shift
        to.springTo(Prop.X, 0f, 0.46f, 0.9f)
        to.animate().alpha(1f).setDuration(240).setInterpolator(Theme.arriveCurve).withEndAction(null).start()
    }

    private fun fadeIn(v: View) {
        if (Theme.reducedMotion) return
        v.animate().cancel()
        v.alpha = 0.55f
        v.animate().alpha(1f).setDuration(140).start()
    }

    private fun setConnection(state: String) {
        when (state) {
            "online", "" -> status.visibility = View.GONE
            "connecting" -> {
                status.text = "Подключение…"
                status.role(Theme.Role.MUTED)
                status.visibility = View.VISIBLE
            }
            else -> {
                status.text = "Нет сети. Сообщения отправятся после подключения"
                status.role(Theme.Role.WARNING)
                status.visibility = View.VISIBLE
            }
        }
    }

    override fun applyInsets(top: Int, bottom: Int, ime: Int) {
        headerSpace.layoutParams = headerSpace.layoutParams.apply { height = top + dp(HEADER) }
        for (pill in listOf(brandPill, actionsPill)) (pill.layoutParams as FrameLayout.LayoutParams).topMargin = top + dp(8)
        header.requestLayout()
        // The cover of the profile reaches under the status bar, as on its own page.
        settingsPage.applyInsets(top, 0, 0)
        (nav.layoutParams as FrameLayout.LayoutParams).bottomMargin = bottom + dp(8) - dp(BottomNav.ROOM_Y)
        nav.requestLayout()
        val listPad = bottom + dp(80)
        for (rv in listOf(chatList, contactList)) rv.setPadding(dp(8), dp(4), dp(8), listPad)
        settingsPage.setBottomPadding(listPad)
        // The bar stays put while the keyboard is open; lists end above the keyboard.
        nav.visibility = if (ime > 0) View.INVISIBLE else View.VISIBLE
        sections.setPadding(0, 0, 0, if (ime > 0) maxOf(0, ime - bottom - dp(72)) else 0)
    }

    override fun onBack(): Boolean {
        if (selection.clear()) return true
        if (archiveShown) { showArchiveEntry(false); return true }
        if (tab != 0) {
            nav.select(0)
            selectTab(0)
            return true
        }
        return false
    }

    private fun refreshEmail() {
        CoreClient.call("email_status") { value,error ->
            if (error != null || value !is JSONObject) return@call
            val missing = !value.optBoolean("verified")
            emailReminder.visibility = if (missing) View.VISIBLE else View.GONE
            if (missing && !emailPrompted && view.isShown) {
                emailPrompted = true
                showEmailBinding(act)
            }
        }
    }

    override fun onShown() {
        stories.reload()
        refreshEmail()
        showArchiveEntry(false)
        root.removeCallbacks(refresh)
        root.post(refresh)
    }

    override fun onEvent(ev: JSONObject) {
        if (ev.str("type") == "email_changed") refreshEmail()
        when (ev.str("type")) {
            "connection" -> setConnection(ev.str("state"))
            "conversations_changed", "contacts_changed", "identity_changed", "sync_reset", "messages_changed" -> {
                root.removeCallbacks(refresh)
                root.postDelayed(refresh, 120)
            }
            "account_changed", "settings_changed" -> settingsPage.load()
            "stories_changed" -> stories.reload()
            "presence" -> {
                root.removeCallbacks(refresh)
                root.postDelayed(refresh, 120)
            }
        }
    }

    companion object {
        val SORTS = listOf("name-asc" to "Имя А–Я", "name-desc" to "Имя Я–А", "recent" to "Дата добавления")
        /** Height of the header below the status bar, dp: a 48 dp capsule and 8 dp above and below it. */
        const val HEADER = 64
    }
}

class Divider(ctx: Context) : View(ctx), Themed {
    override fun onDraw(c: Canvas) = c.drawColor(Theme.p.rim)
    override fun applyTheme() = invalidate()
}

class TintedIcon(ctx: Context, icon: Int, private val role: Theme.Role = Theme.Role.TEXT) : ImageView(ctx), Themed {
    init {
        setImageResource(icon)
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        applyTheme()
    }

    override fun applyTheme() {
        imageTintList = android.content.res.ColorStateList.valueOf(role.color())
    }
}

/**
 * Three items on a glass bar, after the iOS 26 tab bar. A touch lifts the selection into a lens
 * that is larger than the bar; it follows the finger, magnifies what is under it and paints it in
 * the accent color, then lands on the nearest item and shrinks back while that icon hops.
 * The view is [ROOM_X]/[ROOM_Y] dp larger than the bar on each side so the lens can reach past it.
 * Every item is also an invisible child view for TalkBack and the keyboard.
 */
class BottomNav(ctx: Context, items: List<Pair<Int, String>>, private val textOnly: Boolean = false, private val equalWidth: Boolean = true) : LinearLayout(ctx), Themed {
    var onSelect: ((Int) -> Unit)? = null
    private var selected = 0
    private val count = items.size
    private val titles = items.map { it.second }
    private val plainIcons = items.map { if (it.first == 0) null else ctx.getDrawable(it.first)!!.mutate() }
    private val lensIcons = items.map { if (it.first == 0) null else ctx.getDrawable(it.first)!!.mutate() }
    private val bar = GlassDrawable(ctx, radius = ctx.dpf(28))
    private val roomX = ctx.dpf(ROOM_X)
    private val roomY = ctx.dpf(ROOM_Y)
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG)
    private val rimPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE }
    private val shine = Paint(Paint.ANTI_ALIAS_FLAG)
    private val title = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        textAlign = Paint.Align.CENTER
        typeface = weightFace(600)
        textSize = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, if (textOnly) 14f else 11.5f, ctx.resources.displayMetrics)
    }
    private val lens = RectF()
    private val lensPath = Path()
    private var lensX = 0f
    private var lensWidth = 0f
    private var lift = 0f
    private val slide = Spring(0.44f, 0.82f, 0.5f) { lensX = it; invalidate() }
    private val sizing = Spring(0.44f, 0.82f, 0.5f) { lensWidth = it; invalidate() }
    private val lifting = Spring(0.36f, 0.86f) { lift = it; invalidate() }
    private val hops = List(count) { Spring(0.4f, 0.54f) { _ -> invalidate() } }
    private val slop = ViewConfiguration.get(ctx).scaledTouchSlop
    private var downX = 0f
    private var downY = 0f
    private var dragging = false
    private var near = 0
    // The strip this bar scrolls in (the profile tabs), if any: its edges pull the lens along.
    private val strip get() = parent as? HorizontalScrollView
    private var held = false
    private var fingerX = 0f
    private var pulledAt = 0L
    private val edge = IntArray(2)

    /** While the lens is held near an edge of the strip, the strip scrolls and the lens stays under the finger. */
    private val pull = object : Runnable {
        override fun run() {
            val sv = strip
            if (sv == null || !held) return
            val now = AnimationUtils.currentAnimationTimeMillis()
            val dt = (now - pulledAt).coerceIn(0L, 50L) / 1000f
            pulledAt = now
            if (dragging) {
                sv.getLocationOnScreen(edge)
                val x = fingerX - edge[0]
                val zone = dpf(64)
                val push = when {
                    x < zone -> x.coerceAtLeast(0f) / zone - 1f
                    x > sv.width - zone -> 1f - (sv.width - x).coerceAtLeast(0f) / zone
                    else -> 0f
                }
                if (push != 0f) {
                    sv.scrollBy((push * dpf(600) * dt).roundToInt(), 0)
                    getLocationOnScreen(edge)
                    track(fingerX - edge[0])
                }
            }
            postOnAnimation(this)
        }
    }

    init {
        orientation = HORIZONTAL
        setWillNotDraw(false)
        val pad = ctx.dp(PAD)
        setPadding(roomX.toInt() + pad, roomY.toInt() + pad, roomX.toInt() + pad, roomY.toInt() + pad)
        hops.forEach { it.snap(1f) }
        titles.forEachIndexed { i, text ->
            addView(View(ctx).apply {
                contentDescription = text
                isClickable = true
                isFocusable = true
                setOnClickListener { choose(i) }
                setOnFocusChangeListener { _, _ -> this@BottomNav.invalidate() }
            }, if (equalWidth) LayoutParams(0, MATCH, 1f) else LayoutParams((title.measureText(text) + ctx.dpf(28)).toInt(), MATCH))
        }
        updateState()
        applyTheme()
    }

    /** Moves the selection without a touch, e.g. back to the chats. */
    fun select(i: Int, animated: Boolean = true) {
        if (i !in 0 until count) return
        if (i == selected) return
        mark(i)
        slide.response = 0.46f
        slide.damping = 0.84f
        if (animated) { slide.to(center(i)); sizing.to(itemWidth(i)) }
        else { slide.snap(center(i)); sizing.snap(itemWidth(i)) }
        if (animated && isLaidOut) reveal(i)
    }

    /** The bar looks through [source], blurred. */
    fun blurBehind(source: BackdropSource) {
        bar.backdrop = BackdropBlur(source)
        bar.host = this
        source.watch(this)
    }

    /** Scrolls the strip this bar lies in, if any, just far enough to show item [i] whole. */
    private fun reveal(i: Int) {
        val sv = strip ?: return
        val item = getChildAt(i)
        val margin = dp(12)
        val left = item.left - sv.scrollX
        val right = item.right - sv.scrollX
        val dx = when {
            left < margin -> left - margin
            right > sv.width - margin -> right - (sv.width - margin)
            else -> 0
        }
        if (dx != 0) sv.smoothScrollBy(dx, 0)
    }

    private fun choose(i: Int) {
        if (i == selected) return
        Haptics.select(this)
        select(i)
        onSelect?.invoke(i)
    }

    private fun mark(i: Int) {
        selected = i
        updateState()
        hops[i].snap(if (textOnly) 0.92f else 0.72f)
        hops[i].to(1f)
    }

    private fun updateState() {
        for (i in 0 until childCount) getChildAt(i).isSelected = i == selected
    }

    private fun itemWidth(i: Int) = getChildAt(i).width.toFloat()
    private fun center(i: Int) = getChildAt(i).left + itemWidth(i) / 2
    private fun nearest(x: Float) = (0 until count).minBy { kotlin.math.abs(center(it) - x) }
    private fun onBar(x: Float, y: Float) = x >= roomX && x <= width - roomX && y >= roomY && y <= height - roomY

    override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
        super.onLayout(changed, l, t, r, b)
        if (!slide.running) slide.snap(center(selected))
        if (!sizing.running) sizing.snap(itemWidth(selected))
    }

    // The bar takes every touch on itself; the room around it lets touches through to the list.
    override fun onInterceptTouchEvent(e: MotionEvent) = e.actionMasked == MotionEvent.ACTION_DOWN && onBar(e.x, e.y)

    @android.annotation.SuppressLint("ClickableViewAccessibility")
    override fun onTouchEvent(e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                if (!onBar(e.x, e.y)) return false
                downX = e.x
                downY = e.y
                fingerX = e.rawX
                dragging = false
                near = selected
                // The lens keeps the finger, also inside a scrolling strip; the strip moves when the lens reaches its edge.
                parent.requestDisallowInterceptTouchEvent(true)
                if (strip != null) {
                    held = true
                    pulledAt = AnimationUtils.currentAnimationTimeMillis()
                    postOnAnimation(pull)
                }
                lifting.to(1f)
                follow(e.x)
            }
            MotionEvent.ACTION_MOVE -> {
                fingerX = e.rawX
                if (!dragging) {
                    val dx = kotlin.math.abs(e.x - downX)
                    val dy = kotlin.math.abs(e.y - downY)
                    // A mostly vertical gesture on the strip belongs to the page it lies in.
                    if (strip != null && dy > slop && dy > dx) parent.requestDisallowInterceptTouchEvent(false)
                    else if (dx > slop) {
                        dragging = true
                        parent.requestDisallowInterceptTouchEvent(true)
                    }
                }
                track(e.x)
            }
            MotionEvent.ACTION_UP -> land(nearest(e.x))
            MotionEvent.ACTION_CANCEL -> land(selected)
        }
        return true
    }

    /** Follows the finger and ticks when it passes from one item to the next. */
    private fun track(x: Float) {
        follow(x)
        val n = nearest(x)
        if (dragging && n != near) {
            near = n
            Haptics.select(this)
        }
    }

    /** The lifted lens trails the finger a little, which reads as weight. */
    private fun follow(x: Float) {
        slide.response = if (dragging) 0.19f else 0.24f
        slide.damping = 0.9f
        slide.to(x.coerceIn(center(0), center(count - 1)))
        sizing.to(widthAt(x))
    }

    /** Width of the item under [x], eased toward the next one so the lens does not jump at the border of two items. */
    private fun widthAt(x: Float): Float {
        for (i in 0 until count - 1) {
            val a = center(i)
            val b = center(i + 1)
            if (x < b) return itemWidth(i) + (itemWidth(i + 1) - itemWidth(i)) * (if (b > a) ((x - a) / (b - a)).coerceIn(0f, 1f) else 0f)
        }
        return itemWidth(count - 1)
    }

    private fun land(i: Int) {
        dragging = false
        held = false
        removeCallbacks(pull)
        parent.requestDisallowInterceptTouchEvent(false)
        if (i != near) Haptics.select(this)
        slide.response = 0.46f
        slide.damping = 0.82f
        slide.to(center(i))
        sizing.to(itemWidth(i))
        lifting.to(0f)
        if (i != selected) {
            mark(i)
            onSelect?.invoke(i)
        }
        reveal(i)
    }

    override fun onDraw(c: Canvas) {
        super.onDraw(c)
        val p = Theme.p
        val top = roomY
        val bottom = height - roomY
        bar.setBounds(roomX.toInt(), top.toInt(), (width - roomX).toInt(), bottom.toInt())
        bar.draw(c)
        val cw = lensWidth
        val cy = (top + bottom) / 2
        // At rest the lens is the pill on the chosen item; lifted it is wider and taller than the bar.
        val stretch = (kotlin.math.abs(slide.velocity) * 0.02f).coerceAtMost(cw * 0.3f)
        val w = cw * (1f + 0.24f * lift) + stretch
        val rest = bottom - top - dpf(8)
        val h = rest + (bottom - top + dpf(16) - rest) * lift
        lens.set(lensX - w / 2, cy - h / 2, lensX + w / 2, cy + h / 2)
        val r = h / 2
        lensPath.reset()
        lensPath.addRoundRect(lens, r, r, Path.Direction.CW)
        // Outside the lens: the plain items and the lens's shadow. Inside, only the lens content shows.
        c.save()
        c.clipOutPath(lensPath)
        items(c, cy, plainIcons)
        if (lift > 0.01f) {
            fill.color = android.graphics.Color.BLACK
            fill.setShadowLayer(dpf(14) * lift, 0f, dpf(4) * lift, android.graphics.Color.argb((70 * lift).toInt(), 0, 0, 0))
            c.drawRoundRect(lens, r, r, fill)
            fill.clearShadowLayer()
        }
        c.restore()
        val restLens = if (p.dark) 0x2EFFFFFF else 0xB8FFFFFF.toInt()
        val liftLens = if (p.dark) 0x48FFFFFF else 0xD6FFFFFF.toInt()
        fill.color = blendColor(restLens, liftLens, lift)
        c.drawRoundRect(lens, r, r, fill)
        // Under the lens the items are larger and in the accent color, cut to its shape.
        c.save()
        c.clipPath(lensPath)
        val m = 1f + 0.18f * lift
        c.scale(m, m, lensX, cy)
        items(c, cy, lensIcons)
        c.restore()
        // Specular highlight along the upper bevel of the lens, intensifying as it lifts.
        val shineAlpha = ((if (p.dark) 38 else 110) + (70 * lift)).toInt().coerceAtMost(255)
        shine.shader = android.graphics.LinearGradient(0f, lens.top, 0f, cy, android.graphics.Color.argb(shineAlpha, 255, 255, 255), 0x00FFFFFF, android.graphics.Shader.TileMode.CLAMP)
        c.drawRoundRect(lens.left + dpf(2), lens.top + dpf(1.5f), lens.right - dpf(2), cy, r, r, shine)
        rimPaint.strokeWidth = dpf(1) + dpf(0.6f) * lift
        rimPaint.color = blendColor(if (p.dark) 0x58FFFFFF else 0xCCFFFFFF.toInt(), 0xE6FFFFFF.toInt(), lift * 0.85f)
        c.drawRoundRect(lens, r, r, rimPaint)
        for (i in 0 until count) if (getChildAt(i).isFocused) {
            rimPaint.color = p.accent
            rimPaint.strokeWidth = dpf(2)
            val x = center(i)
            c.drawRoundRect(x - itemWidth(i) / 2, top + dpf(4), x + itemWidth(i) / 2, bottom - dpf(4), dpf(24), dpf(24), rimPaint)
        }
    }

    private fun items(c: Canvas, cy: Float, icons: List<android.graphics.drawable.Drawable?>) {
        val half = dpf(11)
        title.color = if (icons === lensIcons) Theme.p.accent else Theme.p.text
        for (i in 0 until count) {
            val x = center(i)
            if (textOnly) {
                c.save()
                c.scale(hops[i].value, hops[i].value, x, cy)
                c.drawText(titles[i], x, cy - (title.ascent() + title.descent()) / 2, title)
                c.restore()
                continue
            }
            val s = half * hops[i].value
            val iy = cy - dpf(8)
            icons[i]?.setBounds((x - s).toInt(), (iy - s).toInt(), (x + s).toInt(), (iy + s).toInt())
            icons[i]?.draw(c)
            c.drawText(titles[i], x, cy + dpf(15.5f), title)
        }
    }

    override fun applyTheme() {
        plainIcons.forEach { it?.setTint(Theme.p.text) }
        lensIcons.forEach { it?.setTint(Theme.p.accent) }
        invalidate()
    }

    companion object {
        const val ROOM_X = 14
        const val ROOM_Y = 10

        /** The padding the bar keeps inside its room, on every side. */
        const val PAD = 4

        /** How far the drawn bar sits from the edge of this view; callers use it to line the bar up. */
        const val BAR_INSET_X = ROOM_X + PAD
    }
}
