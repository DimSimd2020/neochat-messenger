# Документация NeoChat

- [Обзор и заметки о выпусках](../README.md)
- [Клиент для Android](../apps/android/README.md)
- [Клиент для компьютера](../apps/desktop/README.md)
- [Клиент для iOS](../apps/ios/README.md)
- [Legacy-страница подтверждения почты](../apps/email-web/README.md)
- [Визуальный эскиз](design/preview.html) ([Android-просмотр](design/android.html))

## Протокол и машиночитаемые материалы

- [Настройки копирования в беседе](protocol/copy-protection.md) — правила `copy`, `forward`, `screenshot`, запросы и синхронизация.
- [Истории и серии в личных чатах](protocol/stories.md) — конверт `story`, аудитория, срок показа и огонёк.
- [Схема send v1](protocol/send.schema.json) задаёт внешнюю форму запроса `POST /v1/conversations/{id}/messages` (лимиты `maxItems`, проверки UUID, размера расшифрованного ciphertext, аутентификации и подлинности E2EE-конвертов выполняют сервер и ядро).
- [Пример личного сообщения](protocol/send.example.json) содержит **фиктивный ciphertext**, а не криптографический тест-вектор.
- [Пример сообщения группе](protocol/group-send.example.json) также иллюстрирует только внешнюю форму.
- [Макет](design/preview.html) показывает веб-интерфейс на широком экране и Android на узком; демонстрационные данные не уходят в сеть. Снимки веб-версии: [тёмная](design/web-v8-chat.png), [светлая](design/web-v8-light.png), [контакты](design/web-v8-contacts.png).

## Заметки по выпускам и возможностям

- [NeoChat 0.6.1](release-0.6.1.md)
- [NeoChat 0.6.2](12-release-0.6.2.md)
- [NeoChat 0.6.3](13-release-0.6.3.md)
- [Правки 0.6.4](14-release-0.6.4.md)
- [Правки 0.6.5](15-release-0.6.5.md)
- [Правки 0.6.5.1](16-release-0.6.5.1.md)
- [NeoChat 0.6.5.2](17-release-0.6.5.2.md)
- [NeoChat 0.6.7 — профили, упоминания и архив](18-release-0.6.7.md)
- [Firebase Cloud Messaging для Android](19-firebase-push.md)
- [Подтверждённая почта — v0.6.8.1](20-email-verification.md)
- [Несколько аккаунтов на одном устройстве](21-multi-account.md)
- [Оформление интерфейса](22-appearance-themes.md)
- [Повтор расшифровки](23-decryption-retry.md)
- [Закрытый канал alpha](24-alpha-channel.md)
- [Служебные строки группы и ограничение участников](25-group-notices-and-mute.md)
- [Закреплённые сообщения и «Избранное»](26-pins-and-saved.md)
- [Цвет имени и оформление профиля](27-profile-style.md)
- [Отправка видео](28-video.md)
- [Анимированные эмодзи](29-animated-emoji.md)
- [Голосовые сообщения, кружки и расшифровка (0.7.0)](30-voice-circles-stt.md)
- [Формулы LaTeX в чате (0.7.1)](31-latex-formulas.md)
- [Оформление QR-кода и стекло плашек (0.7.2)](32-qr-styles-and-glass.md)
- [Просмотр фото и видео на компьютере (0.7.2.5)](33-desktop-viewer-menu-and-player.md)
- [Скрытые фото, видео и текст (0.7.3 / 0.7.3.1)](34-hidden-media.md)
- [Оформление текста и прощание сообщения (0.7.3.1)](35-text-formatting-and-farewell.md)
- [Android 0.7.5.2: обновление через файловый менеджер](36-android-updates-v0.7.5.2.md)
- [NeoChat Android 0.7.5.4 — кастомизация переходов](37-android-chat-transitions.md)
- [Чек-листы в сообщениях](38-message-checklists.md)

## Правило изменений

Меняя продуктовый лимит, обновлять продукт, протокол, схему, бюджеты и критерии этапов в одном изменении. Меняя E2EE, дополнительно обновлять модель угроз и межплатформенные тест-векторы (в `core/` используется `libsignal-protocol` под лицензией `AGPL-3.0-only`).
