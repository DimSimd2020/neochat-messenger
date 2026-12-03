import PhotosUI
import UIKit
import UniformTypeIdentifiers

/// Base for sheet content: a scrolling vertical stack with a close button.
class SheetViewController: UIViewController {
    let stack = UIStackView()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Theme.canvas
        view.addSubview(BackgroundView(frame: view.bounds))
        let close = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: !Theme.reducedMotion)
        })
        close.accessibilityIdentifier = "sheetClose"
        close.accessibilityLabel = "Закрыть"
        navigationItem.rightBarButtonItem = close
        let scroll = UIScrollView()
        scroll.keyboardDismissMode = .interactive
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 8),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -24),
            stack.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -20),
        ])
    }

    func muted(_ t: String) { stack.addArrangedSubview(label(t, 14, color: Theme.muted)) }
    func heading(_ t: String) { stack.addArrangedSubview(label(t, 17, .semibold)) }
    func clear() { stack.arrangedSubviews.forEach { $0.removeFromSuperview() } }

    func switchRow(_ text: String, on: Bool, _ change: @escaping (Bool) -> Void) -> UIStackView {
        let s = UISwitch()
        s.isOn = on
        s.onTintColor = Theme.action
        s.accessibilityLabel = text
        s.addAction(UIAction { _ in change(s.isOn) }, for: .valueChanged)
        let row = UIStackView(arrangedSubviews: [label(text, 16), s])
        row.alignment = .center
        row.spacing = 12
        return row
    }

    func personRow(_ name: String, _ sub: String, seed: String, avatar: String = "", subColor: UIColor = Theme.muted, nameColor: UIColor? = nil, online: Bool = false, action: (() -> Void)? = nil) -> UIView {
        let av = AvatarView(size: 44)
        av.set(name, seed: seed, avatar: avatar)
        av.online = online
        let t = label(name, 16, .semibold, color: nameColor ?? Theme.text)
        let s = label(sub, 14, color: subColor)
        let col = UIStackView(arrangedSubviews: [t, s])
        col.axis = .vertical
        let row = UIStackView(arrangedSubviews: [av, col])
        row.spacing = 12
        row.alignment = .center
        row.isLayoutMarginsRelativeArrangement = true
        row.layoutMargins = UIEdgeInsets(top: 6, left: 0, bottom: 6, right: 0)
        row.isAccessibilityElement = true
        row.accessibilityLabel = name + ", " + sub
        if let action {
            row.accessibilityTraits = .button
            row.addGestureRecognizer(TapGesture(action))
        }
        return row
    }
}

final class TapGesture: UITapGestureRecognizer {
    private let action: () -> Void
    init(_ action: @escaping () -> Void) {
        self.action = action
        super.init(target: nil, action: nil)
        addTarget(self, action: #selector(fire))
    }
    @objc private func fire() { action() }
}

final class NewContactViewController: SheetViewController {
    var done: (() -> Void)?

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Новый контакт"
        let user = Field("Никнейм")
        let first = Field("Имя (необязательно)")
        first.autocapitalizationType = .words
        let last = Field("Фамилия (необязательно)")
        last.autocapitalizationType = .words
        let err = label("", 14, color: Theme.warning)
        err.isHidden = true
        let add = PillButton("Добавить")
        [user, first, last].forEach(stack.addArrangedSubview)
        let scan = PillButton("Сканировать QR-код", primary: false)
        scan.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            ContactQr.scan(from: self)
        }, for: .touchUpInside)
        muted("Поиск идёт только по точному никнейму: публичного каталога нет. Без своего имени контакт показывается под именем из его профиля.")
        stack.addArrangedSubview(err)
        stack.addArrangedSubview(add)
        stack.addArrangedSubview(scan)
        add.addAction(UIAction { [weak self] _ in
            let f = (first.text ?? "").trimmingCharacters(in: .whitespaces)
            var u = (user.text ?? "").trimmingCharacters(in: .whitespaces)
            if u.hasPrefix("@") { u.removeFirst() }
            if u.isEmpty { err.text = "Введите никнейм"; err.isHidden = false; return }
            add.isEnabled = false
            Core.shared.call("resolve_contact", ["username": u, "first_name": f, "last_name": (last.text ?? "").trimmingCharacters(in: .whitespaces)]) { r in
                add.isEnabled = true
                switch r {
                case .failure(let e):
                    err.text = e.code == "not_found" ? "Пользователь с таким никнеймом не найден" : e.message
                    err.isHidden = false
                case .success:
                    self?.done?()
                    self?.presentingViewController?.toast("Контакт добавлен")
                    self?.dismiss(animated: true)
                }
            }
        }, for: .touchUpInside)
    }
}

/// Call log of this device (calls are logged locally, like the messages about them).
final class RecentCallsViewController: SheetViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Недавние звонки"
        Core.shared.call("list_calls", ["limit": 100]) { [weak self] r in
            guard let self else { return }
            guard case .success(let v) = r else {
                if case .failure(let e) = r { self.toast(e.message) }
                return
            }
            let list = v as? [JSON] ?? []
            if list.isEmpty {
                let t = label("Звонков пока нет", 17, .semibold)
                t.textAlignment = .center
                self.stack.addArrangedSubview(t)
            }
            let time = DateFormatter()
            time.locale = Locale(identifier: "ru_RU")
            for c in list {
                let at = Date(timeIntervalSince1970: TimeInterval(c.int64("at")) / 1000)
                time.dateFormat = Calendar.current.isDateInToday(at) ? "HH:mm" : "d MMM, HH:mm"
                let sub = c.str("text") + " · " + time.string(from: at)
                let cid = c.str("conversation_id")
                self.stack.addArrangedSubview(self.personRow(c.str("peer_name"), sub, seed: c.str("peer_user_id"), avatar: c.str("avatar_path"),
                                                             subColor: c.bool("missed") ? Theme.warning : Theme.muted) { [weak self] in self?.actions(cid) })
            }
            self.muted("Журнал хранится только на этом устройстве.")
        }
    }

    private func actions(_ cid: String) {
        let a = UIAlertController(title: nil, message: nil, preferredStyle: .actionSheet)
        a.addAction(UIAlertAction(title: "Позвонить", style: .default) { [weak self] _ in self?.dial(cid, video: false) })
        a.addAction(UIAlertAction(title: "Видеозвонок", style: .default) { [weak self] _ in self?.dial(cid, video: true) })
        a.addAction(UIAlertAction(title: "Открыть чат", style: .default) { [weak self] _ in
            self?.dismiss(animated: !Theme.reducedMotion) {
                NotificationCenter.default.post(name: .openConversation, object: nil, userInfo: ["id": cid])
            }
        })
        a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
        present(a, animated: !Theme.reducedMotion)
    }

    private func dial(_ cid: String, video: Bool) {
        Core.shared.call("get_conversation", ["conversation_id": cid]) { [weak self] r in
            guard let self else { return }
            guard case .success(let v) = r, let conv = v as? JSON else {
                if case .failure(let e) = r { self.toast(e.message) }
                return
            }
            CallManager.withPermissions(video: video, from: self) { cam in
                self.dismiss(animated: !Theme.reducedMotion) { CallManager.shared.start(conv, video: video && cam) }
            }
        }
    }
}

final class NewChatViewController: SheetViewController {
    private var group = false // group or channel: several people are picked
    private var channel = false
    private var selected: [String] = []
    private let mode = UISegmentedControl(items: ["Личный", "Группа", "Канал"])
    private let titleField = Field("Название группы")
    private let aboutField = Field("Описание (необязательно)")
    private let list = UIStackView()
    private let create = PillButton("Создать группу")
    private var savedRow: UIView?

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Новый чат"
        mode.selectedSegmentIndex = 0
        mode.addAction(UIAction { [weak self] _ in self?.setMode(self?.mode.selectedSegmentIndex ?? 0) }, for: .valueChanged)
        stack.addArrangedSubview(mode)
        // Notes to myself sit above the contacts of a direct chat.
        let saved = personRow("Избранное", "Заметки для себя", seed: "saved") { [weak self] in
            Core.shared.call("open_saved") { r in
                switch r {
                case .failure(let e): self?.toast(e.message)
                case .success(let v):
                    let id = (v as? JSON)?.str("id") ?? ""
                    self?.dismiss(animated: !Theme.reducedMotion) {
                        NotificationCenter.default.post(name: .openConversation, object: nil, userInfo: ["id": id])
                    }
                }
            }
        }
        saved.layer.cornerRadius = 20
        savedRow = saved
        stack.addArrangedSubview(saved)
        let addContact = LinkButton("Новый контакт")
        addContact.contentHorizontalAlignment = .leading
        addContact.addAction(UIAction { [weak self] _ in
            let vc = NewContactViewController()
            vc.done = { self?.reload() }
            self?.navigationController?.pushViewController(vc, animated: true)
        }, for: .touchUpInside)
        stack.addArrangedSubview(addContact)
        titleField.isHidden = true
        stack.addArrangedSubview(titleField)
        aboutField.isHidden = true
        stack.addArrangedSubview(aboutField)
        list.axis = .vertical
        stack.addArrangedSubview(list)
        create.isHidden = true
        create.addAction(UIAction { [weak self] _ in self?.createGroup() }, for: .touchUpInside)
        stack.addArrangedSubview(create)
        reload()
    }

    /// 0 — direct chat, 1 — group, 2 — channel.
    private func setMode(_ m: Int) {
        group = m != 0
        channel = m == 2
        title = ["Новый чат", "Новая группа", "Новый канал"][m]
        titleField.placeholder = channel ? "Название канала" : "Название группы"
        titleField.accessibilityLabel = titleField.placeholder
        titleField.isHidden = !group
        aboutField.isHidden = !group
        create.isHidden = !group
        savedRow?.isHidden = group
        updateCreate()
        reload()
    }

    private func updateCreate() {
        let base = channel ? "Создать канал" : "Создать группу"
        create.setTitle(selected.isEmpty ? base : base + " (\(selected.count))", for: .normal)
    }

    private func reload() {
        Core.shared.call("list_contacts") { [weak self] r in
            guard let self, case .success(let v) = r else { return }
            self.list.arrangedSubviews.forEach { $0.removeFromSuperview() }
            let contacts = v as? [JSON] ?? []
            if contacts.isEmpty { self.list.addArrangedSubview(label("Контактов пока нет. Добавьте человека по имени пользователя.", 14, color: Theme.muted)) }
            for c in contacts {
                let uid = c.str("user_id")
                let on = self.selected.contains(uid)
                let row = self.personRow(c.str("display_name"), (self.group && on ? "✓ выбран · " : "") + "@" + c.str("username"), seed: uid) { [weak self] in self?.tap(uid) }
                row.layer.cornerRadius = 20
                row.backgroundColor = self.group && on ? Theme.accent.withAlphaComponent(0.16) : .clear
                row.accessibilityTraits = self.group && on ? [.button, .selected] : .button
                self.list.addArrangedSubview(row)
            }
        }
    }

    private func tap(_ uid: String) {
        if !group {
            Core.shared.call("open_direct", ["user_id": uid]) { [weak self] r in
                switch r {
                case .failure(let e): self?.toast(e.message)
                case .success(let v):
                    let id = (v as? JSON)?.str("id") ?? ""
                    self?.dismiss(animated: !Theme.reducedMotion) {
                        NotificationCenter.default.post(name: .openConversation, object: nil, userInfo: ["id": id])
                    }
                }
            }
            return
        }
        if let i = selected.firstIndex(of: uid) {
            selected.remove(at: i)
        } else if selected.count >= (channel ? 199 : 49) {
            toast(channel ? "В канале может быть до 199 подписчиков" : "В группе может быть до 49 других участников")
            return
        } else { selected.append(uid) }
        updateCreate()
        reload()
    }

    private func createGroup() {
        let t = (titleField.text ?? "").trimmingCharacters(in: .whitespaces)
        if t.isEmpty { return toast(channel ? "Введите название канала" : "Введите название группы") }
        if selected.isEmpty && !channel { return toast("Выберите участников") }
        create.isEnabled = false
        let p: JSON = ["title": t, "description": (aboutField.text ?? "").trimmingCharacters(in: .whitespaces), "member_ids": selected,
                       "kind": channel ? "channel" : "group"]
        Core.shared.call("create_group", p) { [weak self] r in
            self?.create.isEnabled = true
            switch r {
            case .failure(let e): self?.toast(e.message)
            case .success(let v):
                let id = (v as? JSON)?.str("id") ?? ""
                self?.dismiss(animated: !Theme.reducedMotion) {
                    NotificationCenter.default.post(name: .openConversation, object: nil, userInfo: ["id": id])
                }
            }
        }
    }
}

final class DevicesViewController: SheetViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Устройства"
        reload()
    }

    private func platform(_ p: String) -> String { ["windows": "Windows", "android": "Android", "ios": "iOS"][p] ?? "Устройство" }

    private func reload() {
        do {
            Core.shared.call("devices") { [weak self] r in
                guard let self else { return }
                guard case .success(let v) = r else { if case .failure(let e) = r { self.toast(e.message) }; return }
                self.clear()
                for d in (v as? JSON)?.arr("devices") ?? [] {
                    var sub = self.platform(d.str("platform"))
                    if d.bool("current") { sub += " · это устройство" }
                    let canRevoke = !d.bool("current")
                    let row = self.personRow(d.str("name"), sub, seed: d.str("id"), action: canRevoke ? { [weak self] in self?.confirmRevoke(d) } : nil)
                    self.stack.addArrangedSubview(row)
                }
                self.muted("Отзыв устройства прекращает доставку новых сообщений на него. Уже скачанные на нём копии удалённо не стираются.")
                self.muted("На аккаунте может быть до 10 устройств.")
                self.heading("Вход на компьютере")
                self.muted("Откройте NeoChat на компьютере и отсканируйте QR-код с экрана входа.")
                let scan = PillButton("Сканировать QR-код")
                self.stack.addArrangedSubview(scan)
                let approve: (String) -> Void = { [weak self] qr in
                    scan.isEnabled = false
                    Core.shared.call("qr_login_approve", ["qr": qr]) { r in
                        scan.isEnabled = true
                        switch r {
                        case .failure(let e): self?.toast(e.message)
                        case .success: self?.toast("Вход на компьютере выполнен"); self?.reload()
                        }
                    }
                }
                scan.addAction(UIAction { [weak self] _ in
                    guard let self else { return }
                    QrScannerViewController.present(from: self, prefix: "neochat-login:", onResult: approve)
                }, for: .touchUpInside)
            }
        }
    }

    private func confirmRevoke(_ d: JSON) {
        let a = UIAlertController(title: "Отозвать «\(d.str("name"))»?", message: "Новые сообщения перестанут приходить на это устройство.", preferredStyle: .actionSheet)
        a.addAction(UIAlertAction(title: "Отозвать", style: .destructive) { [weak self] _ in
            Core.shared.call("revoke_device", ["device_id": d.str("id")]) { r in
                switch r {
                case .failure(let e): self?.toast(e.message)
                case .success: self?.toast("Устройство отозвано"); self?.reload()
                }
            }
        })
        a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
        present(a, animated: true)
    }
}

final class AccountsViewController: SheetViewController {
    private var selecting = false

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Сменить аккаунт"
        Core.shared.call("list_accounts") { [weak self] result in
            guard let self else { return }
            switch result {
            case .failure(let e): self.toast(e.message)
            case .success(let value):
                for a in value as? [JSON] ?? [] {
                    let name = a.str("display_name").isEmpty ? "Новый аккаунт" : a.str("display_name")
                    let sub = [a.str("username").isEmpty ? "" : "@" + a.str("username"),
                               a.bool("current") ? "Текущий" : "",
                               a.bool("logged_in") ? "" : "Требуется вход"].filter { !$0.isEmpty }.joined(separator: " · ")
                    self.stack.addArrangedSubview(NavRow("person.crop.circle", name, value: sub) { [weak self] in
                        self?.select("switch_account", ["account_id": a.str("account_id")])
                    })
                }
                self.muted("Остальные аккаунты остаются подключёнными. Их переписка и ключи хранятся отдельно.")
                let add = PillButton("Добавить аккаунт", primary: false)
                add.addAction(UIAction { [weak self] _ in self?.select("add_account") }, for: .touchUpInside)
                self.stack.addArrangedSubview(add)
            }
        }
    }

    private func select(_ method: String, _ params: JSON = [:]) {
        guard !selecting else { return }
        selecting = true
        Core.shared.call(method, params) { [weak self] result in
            guard let self else { return }
            self.selecting = false
            switch result {
            case .failure(let e): self.toast(e.message)
            case .success: self.dismiss(animated: !Theme.reducedMotion)
            }
        }
    }
}

final class SettingsViewController: SheetViewController {
    private var showLastSeen = true
    private var twoFactor = false

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Настройки"
        build()
        Core.shared.call("account_settings") { [weak self] r in
            guard let self, case .success(let v) = r, let o = v as? JSON else { return }
            self.showLastSeen = o["show_last_seen"] as? Bool ?? true
            self.twoFactor = o.bool("two_factor")
            self.build()
        }
    }

    private func push(_ vc: UIViewController) {
        navigationController?.pushViewController(vc, animated: !Theme.reducedMotion)
    }

    private func build() {
        // Animated emoji left the settings screen: a stored "off" must not survive without a switch.
        UserDefaults.standard.removeObject(forKey: "animated_emoji")
        clear()
        section("Аккаунт", [
            NavRow("person.crop.circle", "Имя и описание") { [weak self] in self?.push(EditProfileViewController()) },
            NavRow("qrcode", "Мой QR-код") { [weak self] in self?.push(MyQrViewController()) },
            NavRow("qrcode.viewfinder", "Добавить контакт по QR-коду") { [weak self] in
                guard let self else { return }
                ContactQr.scan(from: self)
            },
            NavRow("person.2", "Сменить аккаунт") { [weak self] in self?.push(AccountsViewController()) },
            NavRow("laptopcomputer.and.iphone", "Устройства") { [weak self] in self?.push(DevicesViewController()) },
        ])

        var privacy: [UIView] = []
        let lastSeen = NavRow("clock", "Время последнего визита", value: showLastSeen ? "Все" : "Никто") {}
        lastSeen.addAction(UIAction { [weak self, weak lastSeen] _ in
            guard let self, let lastSeen else { return }
            self.choose("Кто видит время последнего визита", [(true, "Все"), (false, "Никто")], current: self.showLastSeen, from: lastSeen) { v, name in
                Core.shared.call("set_last_seen_visible", ["visible": v]) { r in
                    switch r {
                    case .failure(let e): self.toast(e.message)
                    case .success:
                        self.showLastSeen = v
                        lastSeen.value.text = name
                    }
                }
            }
        }, for: .touchUpInside)
        privacy.append(lastSeen)
        if AppLock.available {
            let bio = AppLock.biometryName
            let icon = bio == "Face ID" ? "faceid" : bio == "Touch ID" ? "touchid" : "lock"
            var appRow: SwitchRow?
            appRow = SwitchRow(icon, "Вход в приложение: " + bio, on: AppLock.lockApp) { [weak self] on in
                self?.setLock("lock_app", on, appRow)
            }
            privacy.append(appRow!)
            var archiveRow: SwitchRow?
            archiveRow = SwitchRow("archivebox", "Вход в архив: " + bio, on: AppLock.lockArchive) { [weak self] on in
                self?.setLock("lock_archive", on, archiveRow)
            }
            privacy.append(archiveRow!)
            let current = AppLock.afterChoices.first { $0.0 == AppLock.lockAfter }?.1 ?? "Сразу"
            let after = NavRow("timer", "Автоблокировка", value: current) {}
            after.addAction(UIAction { [weak self, weak after] _ in
                guard let self, let after else { return }
                self.choose("Автоблокировка", AppLock.afterChoices, current: AppLock.lockAfter, from: after) { v, name in
                    Prefs.set("lock_after", v)
                    after.value.text = name
                }
            }, for: .touchUpInside)
            privacy.append(after)
        }
        privacy.append(SwitchRow("eye.slash", "Скрывать в переключателе приложений", on: Prefs.bool("secure_screen", false)) { Prefs.set("secure_screen", $0) })
        var tfRow: SwitchRow?
        tfRow = SwitchRow("checkmark.shield", "Двухфакторная авторизация", on: twoFactor) { [weak self] on in
            Core.shared.call("set_two_factor", ["enabled": on]) { r in
                switch r {
                case .failure(let e): self?.toast(e.message); tfRow?.toggle.setOn(!on, animated: true)
                case .success: self?.twoFactor = on
                }
            }
        }
        privacy.append(tfRow!)
        section("Конфиденциальность", privacy)

        section("Уведомления", [
            SwitchRow("bell", "Уведомления о сообщениях", on: Prefs.bool("notifications", true)) { Prefs.set("notifications", $0) },
            NavRow("gear", "Настройки iOS") {
                if let u = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(u) }
            },
        ], footer: "В уведомлении видно только название чата, без текста сообщения.")

        section("Кастомизация", [
            NavRow("slider.horizontal.3", "Тема, переходы и анимации") { [weak self] in self?.push(CustomizationViewController()) },
        ])

        let sort = NavRow("arrow.up.arrow.down", "Сортировка чатов", value: chatSorts.first { $0.0 == Prefs.chatSort }?.1 ?? "") {}
        sort.addAction(UIAction { [weak self, weak sort] _ in
            guard let self, let sort else { return }
            self.choose("Сортировка чатов", chatSorts, current: Prefs.chatSort, from: sort) { v, name in
                Prefs.set("chat_sort", v)
                sort.value.text = name
            }
        }, for: .touchUpInside)
        let quick = NavRow("hand.tap", "Быстрая реакция", value: QuickReaction.current) { [weak self] in
            let vc = QuickReactionViewController()
            vc.onPick = { [weak self] _ in self?.build() }
            self?.push(vc)
        }
        section("Чаты", [
            sort,
            quick,
            SwitchRow("photo", "Автозагрузка фото", on: Prefs.autoload) { Prefs.set("autoload", $0) },
        ])

        let cache = NavRow("trash", "Очистить кэш", value: "…") {}
        let dirs = cacheDirs()
        DispatchQueue.global(qos: .utility).async { [weak cache] in
            let text = SettingsViewController.sizeOf(dirs)
            DispatchQueue.main.async { cache?.value.text = text }
        }
        cache.addAction(UIAction { [weak self, weak cache] _ in
            guard let self else { return }
            let dirs = self.cacheDirs()
            Photos.cache.removeAllObjects()
            DispatchQueue.global(qos: .utility).async { [weak self, weak cache] in
                for d in dirs {
                    for f in (try? FileManager.default.contentsOfDirectory(at: d, includingPropertiesForKeys: nil)) ?? [] {
                        try? FileManager.default.removeItem(at: f)
                    }
                }
                let text = SettingsViewController.sizeOf(dirs)
                DispatchQueue.main.async {
                    cache?.value.text = text
                    self?.toast("Кэш очищен")
                }
            }
        }, for: .touchUpInside)
        let restore = NavRow("clock.arrow.circlepath", "Восстановить переписку") { [weak self] in
            self?.toast("Проверяем зашифрованную копию переписки…")
            Core.shared.call("restore_history") { [weak self] result in
                switch result {
                case .failure(let e): self?.toast(e.message)
                case .success(let value):
                    let restored = (value as? JSON)?.bool("restored") == true
                    self?.toast(restored ? "Копия переписки загружена" : "Сохранённой копии пока нет")
                }
            }
        }
        section("Данные", [cache, restore], footer: "Удаляет временные файлы и расшифрованные копии фото. Переписка остаётся.")

        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
        let channel = NavRow("arrow.triangle.2.circlepath", "Сообщать об обновлениях:", value: Prefs.updateChannel) {}
        channel.value.setContentCompressionResistancePriority(.required, for: .horizontal)
        channel.addAction(UIAction { [weak self, weak channel] _ in
            guard let self, let channel else { return }
            self.choose("Сообщать об обновлениях:", [("stable", "stable"), ("beta", "beta")], current: Prefs.updateChannel, from: channel) { v, name in
                Prefs.set("update_channel", v)
                channel.value.text = name
                (self.view.window?.rootViewController as? RootViewController)?.checkUpdate(manual: true)
            }
        }, for: .touchUpInside)
        section("О приложении", [
            NavRow("info.circle", "Версия", value: version, chevron: false) {},
            channel,
            NavRow("arrow.down.circle", "Проверить обновления") { [weak self] in
                (self?.view.window?.rootViewController as? RootViewController)?.checkUpdate(manual: true)
            },
            NavRow("doc.text", "Лицензии") { [weak self] in self?.push(LicensesViewController()) },
        ])

        let logout = PillButton("Выйти из аккаунта", primary: false)
        logout.setTitleColor(Theme.warning, for: .normal)
        logout.addAction(UIAction { [weak self] _ in self?.confirmLogout() }, for: .touchUpInside)
        stack.addArrangedSubview(logout)
    }

    private func padded(_ v: UIView) -> UIView {
        let wrap = UIView()
        v.translatesAutoresizingMaskIntoConstraints = false
        wrap.addSubview(v)
        NSLayoutConstraint.activate([
            v.topAnchor.constraint(equalTo: wrap.topAnchor, constant: 10), v.bottomAnchor.constraint(equalTo: wrap.bottomAnchor, constant: -10),
            v.leadingAnchor.constraint(equalTo: wrap.leadingAnchor, constant: 14), v.trailingAnchor.constraint(equalTo: wrap.trailingAnchor, constant: -14),
        ])
        return wrap
    }

    private func cacheDirs() -> [URL] {
        [FileManager.default.temporaryDirectory] + FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)
    }

    private static func sizeOf(_ dirs: [URL]) -> String {
        var total: Int64 = 0
        for d in dirs {
            let e = FileManager.default.enumerator(at: d, includingPropertiesForKeys: [.fileSizeKey])
            while let f = e?.nextObject() as? URL {
                total += Int64((try? f.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0)
            }
        }
        if total < 1024 * 1024 { return "\(total / 1024) КБ" }
        return String(format: "%.1f МБ", Double(total) / 1048576).replacingOccurrences(of: ".", with: ",")
    }

    /// Turning a lock on or off asks the system to confirm.
    private func setLock(_ key: String, _ on: Bool, _ row: SwitchRow?) {
        if on {
            AppLock.enable(key, from: self) { ok in
                if !ok { row?.toggle.setOn(false, animated: true) }
            }
        } else {
            AppLock.confirm("Подтвердите, чтобы выключить защиту") { ok in
                if ok { Prefs.set(key, false) }
                else { row?.toggle.setOn(true, animated: true) }
            }
        }
    }

    private func confirmLogout() {
        let a = UIAlertController(title: "Выйти из аккаунта?", message: "Ключи и переписка на этом телефоне будут удалены.", preferredStyle: .actionSheet)
        a.addAction(UIAlertAction(title: "Выйти", style: .destructive) { [weak self] _ in
            Core.shared.call("logout") { _ in
                Prefs.set("lock_app", false)
                Prefs.set("lock_archive", false)
                let root = self?.view.window?.rootViewController as? RootViewController
                self?.dismiss(animated: true) { root?.start() }
            }
        })
        a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
        present(a, animated: true)
    }
}

final class ConversationInfoViewController: SheetViewController, PHPickerViewControllerDelegate {
    private let cid: String

    init(conversationId: String) {
        cid = conversationId
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Сведения"
        reload()
    }

    private func changePhoto(hasPhoto: Bool) {
        let a = UIAlertController(title: "Фото", message: nil, preferredStyle: .actionSheet)
        a.addAction(UIAlertAction(title: "Выбрать фото", style: .default) { [weak self] _ in
            var cfg = PHPickerConfiguration()
            cfg.filter = .images
            cfg.selectionLimit = 1
            let picker = PHPickerViewController(configuration: cfg)
            picker.delegate = self
            self?.present(picker, animated: !Theme.reducedMotion)
        })
        if hasPhoto { a.addAction(UIAlertAction(title: "Удалить фото", style: .destructive) { [weak self] _ in self?.saveGroupPhoto("") }) }
        a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
        a.popoverPresentationController?.sourceView = view
        present(a, animated: !Theme.reducedMotion)
    }

    /// The group photo travels in an end-to-end encrypted control message, so it is a 128 px JPEG under 18 KiB.
    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: !Theme.reducedMotion)
        guard let provider = results.first?.itemProvider else { return }
        provider.loadFileRepresentation(forTypeIdentifier: UTType.image.identifier) { [weak self] url, _ in
            guard let url, let image = Photos.decode(url, maxSide: 512) else {
                DispatchQueue.main.async { self?.toast("Не удалось прочитать фото") }
                return
            }
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            format.opaque = true
            let side: CGFloat = 128
            let square = UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: format).image { ctx in
                UIColor.white.setFill()
                ctx.fill(CGRect(x: 0, y: 0, width: side, height: side))
                let k = side / min(image.size.width, image.size.height)
                let size = CGSize(width: image.size.width * k, height: image.size.height * k)
                image.draw(in: CGRect(x: (side - size.width) / 2, y: (side - size.height) / 2, width: size.width, height: size.height))
            }
            var data: Data?
            for q in [0.75, 0.6, 0.45, 0.3] as [CGFloat] {
                if let d = square.jpegData(compressionQuality: q), d.count <= 18432 { data = d; break }
            }
            let file = FileManager.default.temporaryDirectory.appendingPathComponent("group-\(UUID().uuidString).jpg")
            guard let data, (try? data.write(to: file, options: .atomic)) != nil else {
                DispatchQueue.main.async { self?.toast("Не удалось подготовить фото") }
                return
            }
            DispatchQueue.main.async { self?.saveGroupPhoto(file.path) }
        }
    }

    private func saveGroupPhoto(_ path: String) {
        Core.shared.call("group_set_avatar", ["conversation_id": cid, "path": path]) { [weak self] r in
            if !path.isEmpty { try? FileManager.default.removeItem(atPath: path) }
            switch r {
            case .failure(let e): self?.toast(e.message)
            case .success: self?.reload()
            }
        }
    }

    private func call(_ m: String, _ p: JSON, ok: String? = nil, close: Bool = false) {
        Core.shared.call(m, p) { [weak self] r in
            switch r {
            case .failure(let e): self?.toast(e.message)
            case .success:
                if let ok { self?.toast(ok) }
                if close { self?.dismiss(animated: true) } else { self?.reload() }
            }
        }
    }

    private func reload() {
        Core.shared.call("get_conversation", ["conversation_id": cid]) { [weak self] r in
            guard let self, case .success(let v) = r, let c = v as? JSON else { return }
            self.clear()
            let members = c.arr("members")
            if c.str("kind") == "direct" {
                let peer = c.str("peer_user_id")
                let other = members.first { !$0.bool("me") }
                let handle = other.map { "@" + $0.str("username") } ?? ""
                let seen = c.obj("presence")?.str("text") ?? ""
                self.stack.addArrangedSubview(self.personRow(c.str("title"), seen.isEmpty ? handle : handle + " · " + seen, seed: peer))
                if let bio = other?.str("bio"), !bio.isEmpty { self.stack.addArrangedSubview(label(bio, 15)) }
                Core.shared.call("contact_info", ["user_id": peer]) { r in
                    guard case .success(let iv) = r, let info = iv as? JSON else { return }
                    self.heading("Код безопасности")
                    self.muted("Сравните код с собеседником при встрече или по другому надёжному каналу. Совпадение означает, что сообщения шифруются для его настоящих ключей.")
                    let num = label(info.str("safety_number"), 18, .semibold, color: Theme.accent)
                    num.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: .monospacedDigitSystemFont(ofSize: 18, weight: .semibold))
                    num.accessibilityLabel = "Код безопасности: " + info.str("safety_number")
                    self.stack.addArrangedSubview(num)
                    if info.bool("key_changed") {
                        self.stack.addArrangedSubview(label("Ключ собеседника изменился. Сверьте код перед продолжением", 15, .semibold, color: Theme.warning))
                        let b = PillButton("Код сверен, принять новый ключ")
                        b.addAction(UIAction { _ in self.call("accept_key_change", ["user_id": peer], ok: "Новый ключ принят. Сверьте код ещё раз при возможности") }, for: .touchUpInside)
                        self.stack.addArrangedSubview(b)
                    } else if info.bool("verified") {
                        self.stack.addArrangedSubview(label("Ключ сверен", 15, .semibold, color: Theme.accent))
                    } else {
                        self.stack.addArrangedSubview(label("Ключ ещё не сверен", 15, color: Theme.muted))
                        let b = PillButton("Отметить как сверенный", primary: false)
                        b.addAction(UIAction { _ in self.call("verify_contact", ["user_id": peer]) }, for: .touchUpInside)
                        self.stack.addArrangedSubview(b)
                    }
                    self.muted("Файлы хранятся на сервере в зашифрованном виде 30 дней.")
                }
                return
            }
            let owner = c.bool("is_owner")
            let admin = c.bool("is_admin")
            let channel = c.str("kind") == "channel"
            let gone = c.bool("left") || c.bool("archived")
            let ownerId = c.str("owner_id")
            let admins = Set(c["admins"] as? [String] ?? [])
            // Everyone except me, optionally without one person or with one more.
            let others = { (without: String, with: String) -> [String] in
                members.filter { !$0.bool("me") && $0.str("user_id") != without }.map { $0.str("user_id") } + (with.isEmpty ? [] : [with])
            }
            let canPhoto = c.bool("can_edit_info") && !gone
            self.stack.addArrangedSubview(self.personRow(c.str("title"), (channel ? "Канал · " : "Группа · ") + memberCount(c.int("member_count"), channel: channel) + (canPhoto ? " · нажмите, чтобы сменить фото" : ""),
                                                         seed: self.cid, avatar: c.str("avatar_path"), action: canPhoto ? { self.changePhoto(hasPhoto: !c.str("avatar_path").isEmpty) } : nil))
            if !c.str("description").isEmpty { self.stack.addArrangedSubview(label(c.str("description"), 15)) }
            if c.bool("can_edit_info") && !gone {
                let name = Field(channel ? "Название канала" : "Название группы")
                name.text = c.str("title")
                let about = Field("Описание")
                about.text = c.str("description")
                self.stack.addArrangedSubview(name)
                self.stack.addArrangedSubview(about)
                let save = PillButton("Сохранить название и описание", primary: false)
                save.addAction(UIAction { _ in
                    let t = (name.text ?? "").trimmingCharacters(in: .whitespaces)
                    if t.isEmpty { return self.toast("Введите название") }
                    self.call("group_set_info", ["conversation_id": self.cid, "title": t, "description": (about.text ?? "").trimmingCharacters(in: .whitespaces)], ok: "Сохранено")
                }, for: .touchUpInside)
                self.stack.addArrangedSubview(save)
            }
            self.heading((channel ? "Подписчики: " : "Участники: ") + "\(c.int("member_count"))")
            for m in members {
                let uid = m.str("user_id")
                let me = m.bool("me")
                let warn = m.bool("key_changed")
                var sub = me ? "это вы" : "@" + m.str("username")
                if uid == ownerId { sub += " · владелец" } else if admins.contains(uid) { sub += " · админ" }
                if !m.str("tag").isEmpty { sub += " · " + m.str("tag") }
                let muted = m.int64("muted_until") != 0
                if muted { sub += " · не может писать" }
                let presence = m.obj("presence")
                if !me, let seen = presence?.str("text"), !seen.isEmpty { sub += " · " + seen }
                if warn { sub = "Ключ изменился — сверьте код в личном чате" }
                let name = m.str("display_name")
                // A plain member goes straight to the profile; an admin's menu has it as the first entry.
                let openProfile: () -> Void = { self.navigationController?.pushViewController(PersonProfileViewController(userId: me ? nil : uid), animated: !Theme.reducedMotion) }
                self.stack.addArrangedSubview(self.personRow(name, sub, seed: uid, avatar: m.str("avatar_path"), subColor: warn ? Theme.warning : Theme.muted, nameColor: ProfileStyle.name(m.str("name_color")), online: presence?.bool("online") ?? false, action: !admin || gone ? openProfile : {
                    let a = UIAlertController(title: name, message: nil, preferredStyle: .actionSheet)
                    a.addAction(UIAlertAction(title: "Профиль", style: .default) { _ in openProfile() })
                    a.addAction(UIAlertAction(title: "Тег…", style: .default) { _ in self.editTag(uid, name: name, current: m.str("tag")) })
                    if owner && !me {
                        if admins.contains(uid) {
                            a.addAction(UIAlertAction(title: "Снять права админа", style: .default) { _ in
                                self.call("group_set_members", ["conversation_id": self.cid, "member_ids": others("", ""), "admin_ids": admins.filter { $0 != uid }.sorted()], ok: "Права админа сняты")
                            })
                        } else {
                            a.addAction(UIAlertAction(title: "Назначить админом", style: .default) { _ in
                                self.call("group_set_members", ["conversation_id": self.cid, "member_ids": others("", ""), "admin_ids": admins.sorted() + [uid]], ok: "Назначен админ")
                            })
                        }
                    }
                    if !me && !channel && uid != ownerId && (owner || !admins.contains(uid)) {
                        let mute = { (minutes: Int, done: String) in
                            self.call("group_mute", ["conversation_id": self.cid, "user_id": uid, "minutes": minutes], ok: done)
                        }
                        if muted {
                            a.addAction(UIAlertAction(title: "Снять ограничение", style: .default) { _ in mute(0, "Ограничение снято") })
                        } else {
                            a.addAction(UIAlertAction(title: "Заглушить на час", style: .default) { _ in mute(60, "Участник заглушён на час") })
                            a.addAction(UIAlertAction(title: "Заглушить на сутки", style: .default) { _ in mute(1440, "Участник заглушён на сутки") })
                            a.addAction(UIAlertAction(title: "Заглушить навсегда", style: .default) { _ in mute(-1, "Участник заглушён") })
                        }
                    }
                    if !me && uid != ownerId && (owner || !admins.contains(uid)) {
                        a.addAction(UIAlertAction(title: channel ? "Удалить из канала" : "Исключить из группы", style: .destructive) { _ in
                            self.call("group_set_members", ["conversation_id": self.cid, "member_ids": others(uid, "")], ok: "Исключён. Новые сообщения ему не придут")
                        })
                    }
                    a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
                    self.present(a, animated: true)
                }))
            }
            if admin && !gone {
                let add = PillButton(channel ? "Добавить подписчиков" : "Добавить участников", primary: false)
                add.showsMenuAsPrimaryAction = true
                Core.shared.call("list_contacts") { lr in
                    guard case .success(let lv) = lr else { return }
                    let inGroup = Set(members.map { $0.str("user_id") })
                    let cands = (lv as? [JSON] ?? []).filter { !inGroup.contains($0.str("user_id")) }
                    add.menu = UIMenu(children: cands.isEmpty ? [UIAction(title: "Все контакты уже здесь", attributes: .disabled) { _ in }] : cands.map { cand in
                        UIAction(title: cand.str("display_name")) { _ in
                            self.call("group_set_members", ["conversation_id": self.cid, "member_ids": others("", cand.str("user_id"))], ok: "Добавлен. Прошлые сообщения ему не видны")
                        }
                    })
                }
                self.stack.addArrangedSubview(add)
            }
            if admin && !gone && !channel {
                self.heading("Права участников")
                let st = c.obj("settings") ?? [:]
                for (key, text) in [("members_can_send", "Писать сообщения"), ("members_can_media", "Отправлять фото и файлы"),
                                    ("members_can_polls", "Создавать опросы"), ("members_can_info", "Менять название и описание")] {
                    self.stack.addArrangedSubview(self.switchRow(text, on: st.bool(key)) { on in
                        Core.shared.call("group_set_settings", ["conversation_id": self.cid, key: on]) { r in
                            if case .failure(let e) = r { self.toast(e.message); self.reload() }
                        }
                    })
                }
                self.muted("Владелец и админы могут всё. Сервер не пропускает сообщения тех, кому писать нельзя.")
            } else if channel {
                self.muted("В канале пишут только владелец и админы. Подписчики читают и голосуют в опросах.")
            }
            self.muted("Файлы хранятся на сервере в зашифрованном виде 30 дней.")
            if !gone {
                let leave = PillButton(channel ? "Выйти из канала" : "Выйти из группы", primary: false)
                leave.setTitleColor(Theme.warning, for: .normal)
                leave.addAction(UIAction { _ in
                    let what = owner ? (channel ? "Выйти: канал станет архивным для всех" : "Выйти: группа станет архивной для всех") : "Выйти: новые сообщения перестанут приходить"
                    let a = UIAlertController(title: what, message: nil, preferredStyle: .actionSheet)
                    a.addAction(UIAlertAction(title: "Выйти", style: .destructive) { _ in self.call("group_leave", ["conversation_id": self.cid], close: true) })
                    a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
                    self.present(a, animated: true)
                }, for: .touchUpInside)
                self.stack.addArrangedSubview(leave)
            }
        }
    }

    private func editTag(_ uid: String, name: String, current: String) {
        let a = UIAlertController(title: "Тег: " + name, message: "Тег виден всем рядом с именем. Пустое поле убирает тег.", preferredStyle: .alert)
        a.addTextField { $0.text = current; $0.placeholder = "Например, «дизайн»" }
        a.addAction(UIAlertAction(title: "Отмена", style: .cancel))
        a.addAction(UIAlertAction(title: "Сохранить", style: .default) { [weak self] _ in
            guard let self else { return }
            let t = (a.textFields?.first?.text ?? "").trimmingCharacters(in: .whitespaces)
            self.call("group_set_tag", ["conversation_id": self.cid, "user_id": uid, "tag": t])
        })
        present(a, animated: true)
    }
}

final class NewChecklistViewController: SheetViewController {
    private let accountId: String
    private let conversationId: String
    private let replyId: String?
    private let rows = UIStackView()
    private let add = PillButton("Добавить пункт", primary: false)
    private let send = PillButton("Отправить")
    private let errorLabel = label("", 14, color: Theme.warning)
    private var fields: [UITextField] = []
    var done: (() -> Void)?

    init(accountId: String, conversationId: String, replyId: String?) {
        self.accountId = accountId
        self.conversationId = conversationId
        self.replyId = replyId
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Чек-лист"
        muted("До 12 пунктов. Отмечать их после отправки может автор.")
        rows.axis = .vertical
        rows.spacing = 8
        [rows, add, errorLabel, send].forEach(stack.addArrangedSubview)
        errorLabel.isHidden = true
        appendField(focus: false)
        appendField(focus: false)
        add.addAction(UIAction { [weak self] _ in self?.appendField(focus: true) }, for: .touchUpInside)
        send.addAction(UIAction { [weak self] _ in self?.submit() }, for: .touchUpInside)
    }

    private func appendField(focus: Bool) {
        guard fields.count < 12 else { return }
        let name = "Пункт \(fields.count + 1)"
        let field = Field(name)
        field.accessibilityLabel = name
        fields.append(field)
        rows.addArrangedSubview(field)
        add.isEnabled = fields.count < 12
        if focus { field.becomeFirstResponder() }
    }

    private func showError(_ text: String) {
        errorLabel.text = text
        errorLabel.isHidden = false
        UIAccessibility.post(notification: .announcement, argument: text)
    }

    private func submit() {
        guard accountId == Core.shared.accountId else { return showError("Аккаунт изменился") }
        let items = fields.map { ($0.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        guard !items.isEmpty else { return showError("Добавьте хотя бы один пункт") }
        guard items.allSatisfy({ item in
            item.utf8.count <= 160 && !item.contains("||") &&
                !item.unicodeScalars.contains { $0.properties.generalCategory == .control }
        }) else { return showError("Каждый пункт должен быть коротким, без переносов и спойлеров") }
        var body: JSON = ["_account_id": accountId, "conversation_id": conversationId,
                          "text": items.map { "- [ ] " + $0 }.joined(separator: "\n")]
        if let replyId { body["reply_to"] = replyId }
        send.isEnabled = false
        errorLabel.isHidden = true
        Core.shared.call("send_text", body) { [weak self] result in
            guard let self else { return }
            switch result {
            case .success:
                Haptics.confirm()
                self.done?()
                self.dismiss(animated: !Theme.reducedMotion)
            case .failure(let error):
                self.send.isEnabled = true
                self.showError(error.message)
            }
        }
    }
}

final class NewPollViewController: SheetViewController {
    private let cid: String
    private let question = Field("Вопрос")
    private let options = UIStackView()
    private let more = PillButton("Добавить вариант", primary: false)
    private var anonymous = true
    private var multiple = false

    init(conversationId: String) {
        cid = conversationId
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Новый опрос"
        question.autocapitalizationType = .sentences
        stack.addArrangedSubview(question)
        heading("Варианты ответа")
        options.axis = .vertical
        options.spacing = 8
        stack.addArrangedSubview(options)
        addOption()
        addOption()
        more.addAction(UIAction { [weak self] _ in self?.addOption(focus: true) }, for: .touchUpInside)
        stack.addArrangedSubview(more)
        stack.addArrangedSubview(switchRow("Анонимное голосование", on: true) { [weak self] on in self?.anonymous = on })
        stack.addArrangedSubview(switchRow("Несколько ответов", on: false) { [weak self] on in self?.multiple = on })
        let sendButton = PillButton("Отправить опрос")
        sendButton.addAction(UIAction { [weak self] _ in self?.send(sendButton) }, for: .touchUpInside)
        stack.addArrangedSubview(sendButton)
    }

    private func addOption(focus: Bool = false) {
        guard options.arrangedSubviews.count < 10 else { return }
        let f = Field("Вариант \(options.arrangedSubviews.count + 1)")
        f.autocapitalizationType = .sentences
        options.addArrangedSubview(f)
        more.isHidden = options.arrangedSubviews.count >= 10
        if focus { f.becomeFirstResponder() }
    }

    private func send(_ button: UIButton) {
        let q = (question.text ?? "").trimmingCharacters(in: .whitespaces)
        let opts = options.arrangedSubviews.compactMap { ($0 as? UITextField)?.text?.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        if q.isEmpty { return toast("Введите вопрос") }
        if opts.count < 2 { return toast("Нужно хотя бы два варианта") }
        button.isEnabled = false
        Core.shared.call("send_poll", ["conversation_id": cid, "question": q, "options": opts, "anonymous": anonymous, "multiple": multiple]) { [weak self] r in
            button.isEnabled = true
            switch r {
            case .failure(let e): self?.toast(e.message)
            case .success: self?.dismiss(animated: !Theme.reducedMotion)
            }
        }
    }
}

/// "Что нового": shown once after an update; the notes come from the core.
final class WhatsNewViewController: SheetViewController {
    private let notes: JSON

    init(_ notes: JSON) {
        self.notes = notes
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = notes.str("title")
        for item in notes["items"] as? [String] ?? [] {
            let dot = label("•", 17, .semibold, color: Theme.accent)
            dot.setContentHuggingPriority(.required, for: .horizontal)
            let row = UIStackView(arrangedSubviews: [dot, label(item, 16)])
            row.spacing = 10
            row.alignment = .firstBaseline
            row.isAccessibilityElement = true
            row.accessibilityLabel = item
            stack.addArrangedSubview(row)
        }
        let ok = PillButton("Понятно")
        ok.addAction(UIAction { [weak self] _ in self?.dismiss(animated: !Theme.reducedMotion) }, for: .touchUpInside)
        stack.setCustomSpacing(24, after: stack.arrangedSubviews.last ?? stack)
        stack.addArrangedSubview(ok)
    }

    /// Asks the core whether this version's notes were already seen and marks them.
    static func showIfNeeded(from host: UIViewController) {
        guard let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String else { return }
        Core.shared.call("whats_new", ["version": version, "platform": "ios"]) { [weak host] r in
            guard let host, case .success(let v) = r, let o = v as? JSON, o.bool("show") else { return }
            Core.shared.call("whats_new_seen", ["version": version])
            var top: UIViewController = host
            while let p = top.presentedViewController { top = p }
            top.presentSheet(WhatsNewViewController(o))
        }
    }
}

/// A file or picture waiting to be sent: a private copy in the outgoing folder.
struct OutgoingFile {
    let url: URL
    let name: String
    let mime: String
    var size: Int64 { Int64((try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize) ?? 0) }
    var isImage: Bool { mime.hasPrefix("image/") }
    var isVideo: Bool { mime.hasPrefix("video/") }
}

/// The window every attachment passes through: preview, "send as a file" for pictures, a caption,
/// and the two marks a picture can go out with — hidden until tapped, or shown only once.
final class AttachViewController: SheetViewController {
    private var files: [OutgoingFile]
    private let asPhotos: Bool
    private let more: (@escaping ([OutgoingFile]) -> Void) -> Void
    private let send: ([OutgoingFile], Bool, String, Bool, Int) -> Void
    private let preview = UIStackView()
    private let caption = Field("Подпись")
    private var asFileRow: UIStackView?
    private var spoilerRow: UIStackView?
    private var onceRow: NavRow?
    private var asFile: Bool
    private var spoiler = false
    private var timerMs = 0 // 0: never; -1: once; positive: countdown after opening
    private var sent = false
    private var loadToken = 0

    init(files: [OutgoingFile], asPhotos: Bool, more: @escaping (@escaping ([OutgoingFile]) -> Void) -> Void, send: @escaping ([OutgoingFile], Bool, String, Bool, Int) -> Void) {
        self.files = files
        self.asPhotos = asPhotos
        self.asFile = !asPhotos
        self.more = more
        self.send = send
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var allMedia: Bool { files.allSatisfy { $0.isImage || $0.isVideo } }
    // Pictures and videos can go as such or as files; with anything else in the set there is no choice to offer.
    private var photosNow: Bool { allMedia ? !asFile : asPhotos }

    override func viewDidLoad() {
        super.viewDidLoad()
        preview.axis = .vertical
        preview.spacing = 6
        stack.addArrangedSubview(preview)
        let row = switchRow("Отправить как файл", on: asFile) { [weak self] on in
            self?.asFile = on
            self?.refresh()
        }
        asFileRow = row
        stack.addArrangedSubview(row)
        // A spoiler and a view-once mark belong to a picture or a video, never to a document.
        let spoilerLine = switchRow("Скрыть до нажатия", on: spoiler) { [weak self] on in self?.spoiler = on }
        let onceLine = NavRow("timer", "Удаление медиа", value: "Никогда") { [weak self] in self?.pickTimer() }
        spoilerRow = spoilerLine
        onceRow = onceLine
        stack.addArrangedSubview(spoilerLine)
        stack.addArrangedSubview(onceLine)
        caption.autocapitalizationType = .sentences
        caption.autocorrectionType = .default
        caption.returnKeyType = .send
        caption.addAction(UIAction { [weak self] _ in self?.submit() }, for: .editingDidEndOnExit)
        stack.addArrangedSubview(caption)
        let add = PillButton("Добавить", primary: false)
        add.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            self.more { [weak self] extra in
                guard let self else { return }
                for f in extra where !self.files.contains(where: { $0.url == f.url }) { self.files.append(f) }
                self.refresh()
            }
        }, for: .touchUpInside)
        let go = PillButton("Отправить")
        go.addAction(UIAction { [weak self] _ in self?.submit() }, for: .touchUpInside)
        let buttons = UIStackView(arrangedSubviews: [add, go])
        buttons.spacing = 10
        buttons.distribution = .fillEqually
        stack.addArrangedSubview(buttons)
        refresh()
    }

    private func submit() {
        guard !sent, !files.isEmpty else { return }
        sent = true
        let media = allMedia && photosNow
        send(files, photosNow, (caption.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines), media && spoiler, media ? timerMs : 0)
        dismiss(animated: !Theme.reducedMotion)
    }

    /// Files nobody sent are removed together with the window.
    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        guard !sent, isBeingDismissed || navigationController?.isBeingDismissed == true else { return }
        sent = true
        files.forEach { try? FileManager.default.removeItem(at: $0.url) }
    }

    private func refresh() {
        let media = allMedia
        asFileRow?.isHidden = !media
        let photos = photosNow && media
        spoilerRow?.isHidden = !photos
        onceRow?.isHidden = !photos
        if !photos {
            spoiler = false
            timerMs = 0
        }
        if photos && files.allSatisfy({ $0.isVideo }) {
            title = files.count == 1 ? "Отправить видео" : "Отправить видео: \(files.count)"
        } else if photos && files.contains(where: { $0.isVideo }) {
            title = "Отправить медиа: \(files.count)"
        } else {
            title = photos ? (files.count == 1 ? "Отправить фото" : "Отправить фото: \(files.count)")
                : (files.count == 1 ? "Отправить файл" : "Отправить файлы: \(files.count)")
        }
        preview.arrangedSubviews.forEach { $0.removeFromSuperview() }
        if photos { addImagePreview() } else { addFileRows() }
    }

    private func pickTimer() {
        let options: [(Int, String)] = [
            (0, "Никогда"), (-1, "Один просмотр"), (3_000, "3 секунды"),
            (5_000, "5 секунд"), (10_000, "10 секунд"), (30_000, "30 секунд"),
            (60_000, "1 минута"), (300_000, "5 минут"), (3_600_000, "1 час"), (86_400_000, "24 часа")
        ]
        let sheet = UIAlertController(title: "Удаление после открытия", message: "Таймер запускается только после первого открытия. Закрытие не останавливает отсчёт.", preferredStyle: .actionSheet)
        for (value, name) in options {
            sheet.addAction(UIAlertAction(title: (value == timerMs ? "✓ " : "") + name, style: .default) { [weak self] _ in
                self?.timerMs = value
                self?.onceRow?.value.text = name
            })
        }
        sheet.addAction(UIAlertAction(title: "Свое время…", style: .default) { [weak self] _ in
            let editor = UIAlertController(title: "Секунды до удаления", message: "От 1 до 86400 секунд", preferredStyle: .alert)
            editor.addTextField { $0.keyboardType = .numberPad; $0.placeholder = "Например, 90" }
            editor.addAction(UIAlertAction(title: "Отмена", style: .cancel))
            editor.addAction(UIAlertAction(title: "Сохранить", style: .default) { [weak self, weak editor] _ in
                guard let raw = editor?.textFields?.first?.text, let seconds = Int(raw), (1...86400).contains(seconds) else {
                    self?.toast("Введите время от 1 до 86400 секунд")
                    return
                }
                self?.timerMs = seconds * 1_000
                self?.onceRow?.value.text = "\(seconds) с"
            })
            self?.present(editor, animated: !Theme.reducedMotion)
        })
        sheet.addAction(UIAlertAction(title: "Отмена", style: .cancel))
        sheet.popoverPresentationController?.sourceView = onceRow
        sheet.popoverPresentationController?.sourceRect = onceRow?.bounds ?? .zero
        present(sheet, animated: !Theme.reducedMotion)
    }

    private func addImagePreview() {
        let box = UIView()
        box.heightAnchor.constraint(equalToConstant: 220).isActive = true
        box.layer.cornerRadius = 14
        box.layer.cornerCurve = .continuous
        box.clipsToBounds = true
        box.backgroundColor = Theme.rim
        let img = UIImageView()
        img.contentMode = .scaleAspectFill
        img.clipsToBounds = true
        img.translatesAutoresizingMaskIntoConstraints = false
        img.isAccessibilityElement = true
        let video = files[0].isVideo
        img.accessibilityLabel = files.count > 1 ? "Первое из \(files.count): " + (video ? "видео" : "фото") : (video ? "Видео" : "Фото")
        box.addSubview(img)
        NSLayoutConstraint.activate([
            img.topAnchor.constraint(equalTo: box.topAnchor), img.bottomAnchor.constraint(equalTo: box.bottomAnchor),
            img.leadingAnchor.constraint(equalTo: box.leadingAnchor), img.trailingAnchor.constraint(equalTo: box.trailingAnchor),
        ])
        if video {
            let mark = VideoMarkView()
            mark.translatesAutoresizingMaskIntoConstraints = false
            box.addSubview(mark)
            NSLayoutConstraint.activate([
                mark.topAnchor.constraint(equalTo: box.topAnchor), mark.bottomAnchor.constraint(equalTo: box.bottomAnchor),
                mark.leadingAnchor.constraint(equalTo: box.leadingAnchor), mark.trailingAnchor.constraint(equalTo: box.trailingAnchor),
            ])
        }
        if files.count > 1 {
            let badge = label("+\(files.count - 1)", 13, .semibold, color: .white)
            badge.textAlignment = .center
            badge.backgroundColor = UIColor(white: 0, alpha: 0.6)
            badge.layer.cornerRadius = 14
            badge.clipsToBounds = true
            badge.translatesAutoresizingMaskIntoConstraints = false
            box.addSubview(badge)
            NSLayoutConstraint.activate([
                badge.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -10),
                badge.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -10),
                badge.heightAnchor.constraint(equalToConstant: 28), badge.widthAnchor.constraint(greaterThanOrEqualToConstant: 44),
            ])
        }
        preview.addArrangedSubview(box)
        loadToken += 1
        let token = loadToken
        let url = files[0].url
        DispatchQueue.global(qos: .userInitiated).async {
            let decoded = video ? Videos.poster(url, maxSide: 900) : Photos.decode(url, maxSide: 900)
            DispatchQueue.main.async { [weak self] in
                if let self, self.loadToken == token { img.image = decoded }
            }
        }
    }

    private func addFileRows() {
        for f in files.prefix(4) {
            let icon = UIImageView(image: UIImage(systemName: "doc.fill"))
            icon.tintColor = Theme.accent
            icon.contentMode = .center
            icon.backgroundColor = Theme.rim
            icon.layer.cornerRadius = 12
            icon.layer.cornerCurve = .continuous
            icon.widthAnchor.constraint(equalToConstant: 44).isActive = true
            icon.heightAnchor.constraint(equalToConstant: 44).isActive = true
            let name = label(f.name, 15, .semibold)
            name.lineBreakMode = .byTruncatingMiddle
            let col = UIStackView(arrangedSubviews: [name, label(sizeText(f.size), 13, color: Theme.muted)])
            col.axis = .vertical
            let row = UIStackView(arrangedSubviews: [icon, col])
            row.spacing = 12
            row.alignment = .center
            row.isAccessibilityElement = true
            row.accessibilityLabel = f.name + ", " + sizeText(f.size)
            preview.addArrangedSubview(row)
        }
        if files.count > 4 { preview.addArrangedSubview(label("и ещё \(files.count - 4)", 13, color: Theme.muted)) }
    }
}

final class LicensesViewController: SheetViewController {
    private let textView = UITextView()
    private let tabs = UISegmentedControl(items: ["Уведомления", "AGPL-3.0"])

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Лицензии и исходный код"
        tabs.selectedSegmentIndex = 0
        tabs.addAction(UIAction { [weak self] _ in self?.loadSelected() }, for: .valueChanged)
        stack.addArrangedSubview(tabs)

        textView.isEditable = false
        textView.isSelectable = true
        textView.backgroundColor = Theme.glass
        textView.textColor = Theme.text
        textView.font = UIFont.monospacedSystemFont(ofSize: 12, weight: .regular)
        textView.layer.cornerRadius = 14
        textView.layer.cornerCurve = .continuous
        textView.textContainerInset = UIEdgeInsets(top: 12, left: 10, bottom: 12, right: 10)
        textView.heightAnchor.constraint(greaterThanOrEqualToConstant: 420).isActive = true
        stack.addArrangedSubview(textView)
        loadSelected()
    }

    private func loadSelected() {
        let showLicense = tabs.selectedSegmentIndex == 1
        textView.text = "Загрузка…"
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let url = showLicense
                ? Bundle.main.url(forResource: "LICENSE", withExtension: nil)
                : Bundle.main.url(forResource: "THIRD_PARTY_NOTICES", withExtension: "txt")
            let text = url.flatMap { try? String(contentsOf: $0, encoding: .utf8) } ?? "Не удалось загрузить текст лицензии."
            DispatchQueue.main.async {
                guard let self, (self.tabs.selectedSegmentIndex == 1) == showLicense else { return }
                self.textView.text = text
                self.textView.setContentOffset(.zero, animated: false)
            }
        }
    }
}
