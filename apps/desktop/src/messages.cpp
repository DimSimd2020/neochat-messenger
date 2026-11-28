#include "messages.h"

#include "chrome.h"
#include "filepicker.h"
#include "playback.h"
#include "popupmenu.h"
#include "transcriber.h"
#include "videoplayer.h"

#include "animatedemoji.h"
#include "core.h"
#include "emoji.h"
#include "mathtext.h"
#include "profilestyle.h"
#include "theme.h"
#include "widgets.h"

#include <QApplication>
#include <QClipboard>
#include <QContextMenuEvent>
#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QFileInfo>
#include <QAbstractTextDocumentLayout>
#include <QFontDatabase>
#include <QGraphicsOpacityEffect>
#include <QHelpEvent>
#include <QHBoxLayout>
#include <QImageReader>
#include <QJsonArray>
#include <QKeyEvent>
#include <QLocale>
#include <QPainter>
#include <QProcess>
#include <QPropertyAnimation>
#include <QScrollBar>
#include <QScreen>
#include <QSet>
#include <QSettings>
#include <QToolButton>
#include <QWidgetAction>
#include <QStandardPaths>
#include <QTextBlock>
#include <QTextCursor>
#include <QTextDocument>
#include <QUrl>
#include <limits>

#ifdef Q_OS_WIN
#include <qt_windows.h>
// The older SDKs of Qt's toolchains do not know this value: 0x11 is what Windows expects.
#ifndef WDA_EXCLUDEFROMCAPTURE
#define WDA_EXCLUDEFROMCAPTURE 0x11
#endif
#endif

namespace {

qint64 clockMs()
{
    static QElapsedTimer t = [] {
        QElapsedTimer e;
        e.start();
        return e;
    }();
    return t.elapsed();
}

constexpr qreal kAppearMs = 220;
constexpr qreal kGoneMs = 420;    // a deleted message dissolving and closing under itself
constexpr qreal kRevealMs = 460;  // a cover opening or closing
constexpr qreal kPadH = 15;
constexpr qreal kPadTop = 9;
constexpr qreal kPadBottom = 7;

QString dateTitle(const QDate &d)
{
    const QLocale ru(QLocale::Russian);
    const QDate today = QDate::currentDate();
    const QString day = ru.toString(d, d.year() == today.year() ? "d MMMM" : "d MMMM yyyy");
    if (d == today)
        return QStringLiteral("Сегодня, ") + day;
    if (d == today.addDays(-1))
        return QStringLiteral("Вчера, ") + day;
    return day;
}

QString sizeText(qint64 bytes)
{
    const QLocale ru(QLocale::Russian);
    if (bytes < 1024)
        return QStringLiteral("%1 Б").arg(bytes);
    if (bytes < 1024 * 1024)
        return QStringLiteral("%1 КБ").arg(ru.toString(bytes / 1024.0, 'f', 0));
    return QStringLiteral("%1 МБ").arg(ru.toString(bytes / 1048576.0, 'f', 1));
}

QString kindText(const QString &mime, const QString &name)
{
    const QString ext = name.section('.', -1).toUpper();
    if (mime == "application/pdf")
        return QStringLiteral("PDF-документ");
    if (mime.startsWith("image/"))
        return QStringLiteral("Изображение");
    if (mime.startsWith("video/"))
        return QStringLiteral("Видео");
    if (mime.startsWith("audio/"))
        return QStringLiteral("Аудио");
    if (!ext.isEmpty() && ext.size() <= 5 && name.contains('.'))
        return QStringLiteral("Файл ") + ext;
    return QStringLiteral("Файл");
}

QString statusText(const QJsonObject &m)
{
    const QString s = m.value("status").toString();
    if (s == "queued")
        return QStringLiteral("В очереди");
    if (s == "sent")
        return QStringLiteral("На сервере");
    if (s == "delivered")
        return QStringLiteral("Доставлено");
    if (s == "read")
        return QStringLiteral("Прочитано");
    if (s == "failed")
        return QStringLiteral("Не отправлено");
    return {};
}

QString messageText(const QJsonObject &m)
{
    return m.value("text").toString();
}

QFont textFont() { return Theme::instance()->font(15.5); }
QFont metaFont() { return Theme::instance()->font(11.5); }
QFont pollFont() { return Theme::instance()->font(15.5, QFont::DemiBold); }
QFont reactFont() { return Theme::instance()->font(13.5, QFont::DemiBold); }

// One to three emoji without text are drawn large, without a bubble.
QFont bigEmojiFont(int n)
{
    QFont f(QStringLiteral("Segoe UI Emoji"));
    f.setPixelSize(n <= 1 ? 52 : n == 2 ? 42 : 34);
    return f;
}

int bigEmojiCount(const QJsonObject &m)
{
    if (m.value("kind").toString() != "text" || m.value("reply_to").isObject())
        return 0;
    return m.value("emoji_only").toInt();
}

// When the animation of a big-emoji message began: the first time it was painted.
qint64 emojiStart(const QString &id)
{
    static QHash<QString, qint64> started;
    if (!started.contains(id))
        started.insert(id, clockMs());
    return started.value(id);
}

// Asks the view to paint again in a moment while an animation runs.
void keepPainting(const QWidget *w)
{
    static qint64 until = 0;
    const qint64 now = clockMs();
    if (!w || now < until)
        return;
    until = now + 30;
    auto *view = const_cast<QWidget *>(w);
    QTimer::singleShot(33, view, [view] {
        if (auto *area = qobject_cast<QAbstractScrollArea *>(view))
            area->viewport()->update();
        else
            view->update();
    });
}

bool isImage(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("image").toBool();
}

bool isVideo(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("video").toBool();
}

bool isVoice(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("voice").toBool();
}

bool isCircle(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("circle").toBool();
}

// Hidden media: a spoiler is only a presentation mark, a view-once file is destroyed once it has
// been opened. Both come from the core, which already knows whether this device opened them.
bool isOnce(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("once").toBool();
}

bool isTimed(const QJsonObject &m)
{
    return m.value("file").toObject().value("ttl_ms").toDouble() > 0;
}

bool isViewed(const QJsonObject &m)
{
    return isOnce(m) && m.value("file").toObject().value("viewed").toBool();
}

bool isSpoiler(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("spoiler").toBool();
}

// The sender's mark itself, open or closed here: such a picture always carries a cover.
bool isHiddenMedia(const QJsonObject &m)
{
    return m.value("kind").toString() == "file" && m.value("file").toObject().value("hidden").toBool();
}

bool hasHiddenText(const QJsonObject &m)
{
    for (const auto &v : m.value("spans").toArray())
        if (v.toObject().value("spoiler").toBool())
            return true;
    return false;
}

// What a screen reader is told instead of the hidden words.
QString spokenText(const QJsonObject &m)
{
    if (!hasHiddenText(m))
        return messageText(m);
    QString out;
    for (const auto &v : m.value("spans").toArray()) {
        const QJsonObject s = v.toObject();
        out += s.value("spoiler").toBool() ? QStringLiteral("скрытый текст") : s.value("text").toString();
    }
    return out;
}

QFont transcriptFont()
{
    return Theme::instance()->font(14);
}

QString transcriptOf(const QJsonObject &m, bool *has)
{
    const QJsonValue v = m.value("file").toObject().value("transcript");
    *has = v.isString();
    return v.toString();
}

// 0:07, 12:30, 1:02:03.
QString clockText(qint64 ms)
{
    const qint64 total = qMax<qint64>(0, ms / 1000);
    const qint64 h = total / 3600, m = total % 3600 / 60, s = total % 60;
    return h > 0 ? QStringLiteral("%1:%2:%3").arg(h).arg(m, 2, 10, QLatin1Char('0')).arg(s, 2, 10, QLatin1Char('0'))
                 : QStringLiteral("%1:%2").arg(m).arg(s, 2, 10, QLatin1Char('0'));
}

QString votesText(int n)
{
    const int m10 = n % 10, m100 = n % 100;
    const char *word = (m10 == 1 && m100 != 11) ? "голос" : (m10 >= 2 && m10 <= 4 && (m100 < 12 || m100 > 14)) ? "голоса" : "голосов";
    return QString::number(n) + " " + QString::fromUtf8(word);
}

// Rich text of a message built from the core's markdown spans, with the places of its hidden
// runs; cached per text and font.
struct Rich {
    QTextDocument *doc = nullptr;
    QList<QPair<int, int>> hidden;
};

Rich *rich(const QJsonObject &m)
{
    static QHash<QString, Rich *> cache;
    const QFont font = textFont();
    const bool out = m.value("outgoing").toBool();
    // Outgoing bubbles are blue, the same family as the accent, so the tag color is part of the cache key.
    const QString key = m.value("id").toString() + '|' + font.family() + '|' + QString::number(font.pointSizeF()) + '|'
        + messageText(m) + (out ? QStringLiteral("|out") : QStringLiteral("|in"))
        + Theme::p().accent.name() + (Theme::instance()->isDark() ? QStringLiteral("|d") : QStringLiteral("|l"));
    if (Rich *r = cache.value(key))
        return r;
    if (cache.size() > 3000) {
        for (Rich *r : cache) {
            delete r->doc;
            delete r;
        }
        cache.clear();
    }
    auto *r = new Rich;
    auto *d = new QTextDocument;
    r->doc = d;
    d->setDocumentMargin(0);
    d->setDefaultFont(font);
    QTextOption o;
    o.setWrapMode(QTextOption::WrapAtWordBoundaryOrAnywhere);
    d->setDefaultTextOption(o);
    QTextCursor cur(d);
    const QJsonArray spans = m.value("spans").toArray();
    if (spans.isEmpty())
        cur.insertText(messageText(m));
    QFont mono = QFontDatabase::systemFont(QFontDatabase::FixedFont);
    if (font.pixelSize() > 0)
        mono.setPixelSize(qRound(font.pixelSize() * 0.9));
    else
        mono.setPointSizeF(font.pointSizeF() * 0.9);
    for (const auto &v : spans) {
        const QJsonObject s = v.toObject();
        if (s.contains("math")) {
            mathtext::insert(cur, s, font);
            continue;
        }
        QTextCharFormat f;
        if (s.value("code").toBool() || s.value("pre").toBool()) {
            f.setFont(mono);
            f.setBackground(QColor(127, 127, 127, 48));
        }
        if (s.value("bold").toBool())
            f.setFontWeight(QFont::Bold);
        if (s.value("italic").toBool())
            f.setFontItalic(true);
        if (s.value("strike").toBool())
            f.setFontStrikeOut(true);
        if (s.contains("mention")) {
            const QString name = s.value("mention").toString();
            const bool broadcast = name.compare(QStringLiteral("everyone"), Qt::CaseInsensitive) == 0
                || name.compare(QStringLiteral("here"), Qt::CaseInsensitive) == 0;
            // Warm sand on a blue bubble; accent stays on incoming, where the bubble is not blue.
            f.setForeground(out ? QColor(QStringLiteral("#FFE3A1")) : Theme::p().accent);
            f.setFontWeight(QFont::DemiBold);
            if (!broadcast) {
                f.setFontUnderline(true);
                f.setAnchor(true);
                f.setAnchorHref(QStringLiteral("mention:") + name);
            }
        }
        if (s.contains("link")) {
            f.setAnchor(true);
            f.setAnchorHref(s.value("link").toString());
            f.setFontUnderline(true);
        }
        QString t = s.value("text").toString();
        if (s.value("pre").toBool()) {
            // A code block always stands on its own lines.
            if (!cur.atBlockStart())
                cur.insertBlock();
            cur.insertText(t, f);
            cur.insertBlock();
            cur.setCharFormat({});
            continue;
        }
        const int at = cur.position();
        cur.insertText(t, f);
        if (s.value("spoiler").toBool())
            r->hidden << qMakePair(int(at), int(cur.position()));
    }
    // Drop the empty line a trailing code block leaves behind.
    if (cur.block().text().isEmpty() && cur.block().previous().isValid()) {
        cur.deletePreviousChar();
    }
    cache.insert(key, r);
    return r;
}

QTextDocument *textDoc(const QJsonObject &m)
{
    return rich(m)->doc;
}

// Floating pill with bulk actions while several messages are checked.
class CheckBar : public QWidget {
public:
    using QWidget::QWidget;

protected:
    void paintEvent(QPaintEvent *) override
    {
        QPainter p(this);
        p.setRenderHint(QPainter::Antialiasing);
        const Palette &c = Theme::p();
        p.setPen(QPen(c.border, 1));
        p.setBrush(c.raised);
        p.drawRoundedRect(rect().adjusted(0.5, 0.5, -0.5, -0.5), 22, 22);
    }
};

// Full-window photo viewer: a left click, Esc or Space closes it; a right click opens the actions
// of this picture instead, when the caller passed them. Fades unless motion is reduced.
class PhotoViewer : public QWidget {
    Q_OBJECT
public:
    PhotoViewer(QWidget *win, const QImage &img, std::function<void(PopupMenu *)> actions = {})
        : QWidget(win), m_img(img), m_actions(std::move(actions))
    {
        setAttribute(Qt::WA_DeleteOnClose);
        setFocusPolicy(Qt::StrongFocus);
        setAccessibleName(QStringLiteral("Просмотр фото. Esc — закрыть, правая кнопка — действия"));
        setGeometry(win->rect());
        win->installEventFilter(this);
        auto *fx = new QGraphicsOpacityEffect(this);
        fx->setOpacity(0);
        setGraphicsEffect(fx);
        m_fade = new QPropertyAnimation(fx, "opacity", this);
        show();
        raise();
        setFocus(Qt::OtherFocusReason);
        fade(1);
    }

signals:
    // Emitted once the fade out has finished, for whoever opened the viewer and follows it.
    void closed();

protected:
    bool eventFilter(QObject *o, QEvent *e) override
    {
        if (o == parent() && e->type() == QEvent::Resize)
            setGeometry(parentWidget()->rect());
        return false;
    }
    void paintEvent(QPaintEvent *) override
    {
        QPainter p(this);
        p.setRenderHint(QPainter::SmoothPixmapTransform);
        p.fillRect(rect(), QColor(4, 9, 20, 236));
        const QRectF avail = QRectF(rect()).adjusted(32, 32, -32, -32);
        const qreal s = qMin(qMin(avail.width() / m_img.width(), avail.height() / m_img.height()), 1.0 / devicePixelRatioF());
        QSizeF sz = QSizeF(m_img.size()) * s;
        p.drawImage(QRectF(avail.center() - QPointF(sz.width() / 2, sz.height() / 2), sz), m_img);
    }
    // Only a left click is a way out: the right one belongs to the menu of the picture.
    void mousePressEvent(QMouseEvent *e) override
    {
        if (e->button() == Qt::LeftButton)
            fade(0);
    }
    void contextMenuEvent(QContextMenuEvent *e) override
    {
        if (!m_actions)
            return;
        auto *menu = new PopupMenu(this);
        m_actions(menu);
        menu->popup(e->globalPos());
    }
    void keyPressEvent(QKeyEvent *e) override
    {
        if (e->key() == Qt::Key_Escape || e->key() == Qt::Key_Space || e->key() == Qt::Key_Return)
            fade(0);
    }

private:
    void fade(qreal to)
    {
        m_fade->stop();
        m_fade->setDuration(Theme::ms(180));
        m_fade->setEndValue(to);
        if (to == 0) {
            disconnect(m_fade, &QPropertyAnimation::finished, this, nullptr);
            connect(m_fade, &QPropertyAnimation::finished, this, [this] {
                emit closed();
                close();
            });
        }
        m_fade->start();
    }
    QImage m_img;
    std::function<void(PopupMenu *)> m_actions;
    QPropertyAnimation *m_fade;
};

// Reads a picture for full-window viewing with a bound: a message can carry a photo far larger
// than the screen, and it must not be loaded pixel for pixel.
QImage viewerImage(const QString &path)
{
    QImageReader reader(path);
    reader.setAutoTransform(true);
    if (reader.size().isValid())
        reader.setScaledSize(reader.size().scaled(4096, 4096, Qt::KeepAspectRatio));
    return reader.read();
}

// The right-click menu of an open picture, shared by the chat and the album. Actions that need
// the window back close the viewer first; "Копировать" and "Сохранить как…" leave it open.
void viewerMenu(PopupMenu *menu, const QJsonObject &m, QWidget *ctx,
                std::function<void()> jump, std::function<void()> copy, std::function<void()> forward,
                std::function<void()> save, std::function<void()> showAlbum)
{
    const QString id = m.value("id").toString();
    auto *viewer = qobject_cast<PhotoViewer *>(menu->parent());
    auto closeViewer = [viewer] {
        if (viewer)
            viewer->close();
    };
    menu->addAction(QStringLiteral("Перейти к сообщению"), ctx, [closeViewer, jump] {
        closeViewer();
        jump();
    });
    if (copy)
        menu->addAction(QStringLiteral("Копировать"), ctx, copy);
    if (forward)
        menu->addAction(QStringLiteral("Переслать"), ctx, [closeViewer, forward] {
            closeViewer();
            forward();
        });
    menu->addAction(QStringLiteral("Удалить"), ctx, [ctx, id, closeViewer] {
        closeViewer();
        Core::instance()->call("delete_local_message", {{"message_id", id}}, ctx, [ctx](const QJsonValue &, const CoreError &e) {
            auto *view = qobject_cast<MessageView *>(ctx);
            if (!e.ok() && view)
                view->toast(e.message);
        });
    });
    if (save)
        menu->addAction(QStringLiteral("Сохранить как…"), ctx, save);
    menu->addAction(QStringLiteral("Все фотографии"), ctx, [closeViewer, showAlbum] {
        closeViewer();
        showAlbum();
    });
}

// ---- a view-once file ----

// Windows keeps a whole top-level window out of screenshots and screen recordings; a widget inside
// the chat cannot be excluded on its own, and putting the flag on the main window would blank the
// whole program. So a view-once picture or video leaves the chat into this window, and closing it
// is the moment the core destroys the file on every device.
class SecureViewer : public QWidget {
    Q_OBJECT
public:
    SecureViewer(QWidget *host, const QString &id, bool timed = false)
        : QWidget(host->window() ? host->window() : host, Qt::Dialog | Qt::FramelessWindowHint), m_id(id), m_timed(timed)
    {
        setObjectName(QStringLiteral("secureViewer"));
        setAttribute(Qt::WA_DeleteOnClose);
        setFocusPolicy(Qt::StrongFocus);
        setAccessibleName(timed ? QStringLiteral("Просмотр вложения с таймером. Esc — закрыть")
                               : QStringLiteral("Просмотр одноразового вложения. Esc — закрыть"));
        QWidget *owner = parentWidget();
        const QRect box = owner ? QRect(owner->mapToGlobal(QPoint(0, 0)), owner->size()) : screen()->availableGeometry();
        QRect bounds = box.adjusted(box.width() / 7, box.height() / 8, -box.width() / 7, -box.height() / 8);
        const QRect available = (owner ? owner->screen() : screen())->availableGeometry();
        bounds.setSize(bounds.size().boundedTo(available.size()));
        bounds.moveLeft(qBound(available.left(), bounds.left(), available.right() - bounds.width() + 1));
        bounds.moveTop(qBound(available.top(), bounds.top(), available.bottom() - bounds.height() + 1));
        setGeometry(bounds);
        show();
        blockCapture();
        raise();
        setFocus(Qt::OtherFocusReason);
    }

    // The picture of a photo; a video brings its own player as a child widget.
    void setPhoto(const QImage &img)
    {
        m_img = img;
        update();
    }

signals:
    // Something the chat should say: a system that cannot block capture, or a refusal of the core.
    void note(const QString &text);

protected:
    void paintEvent(QPaintEvent *) override
    {
        QPainter p(this);
        p.fillRect(rect(), QColor(4, 9, 20));
        if (!m_img.isNull()) {
            p.setRenderHint(QPainter::SmoothPixmapTransform);
            const QRectF avail = QRectF(rect()).adjusted(16, 16, -16, -46);
            const qreal k = qMin(qMin(avail.width() / m_img.width(), avail.height() / m_img.height()), 1.0 / devicePixelRatioF());
            const QSizeF sz = QSizeF(m_img.size()) * k;
            p.drawImage(QRectF(avail.center() - QPointF(sz.width() / 2, sz.height() / 2), sz), m_img);
            p.setPen(QColor(255, 255, 255, 190));
            p.setFont(Theme::instance()->font(12.5));
            p.drawText(QRectF(16, height() - 40, width() - 32, 24), Qt::AlignHCenter,
                       m_timed ? QStringLiteral("Фото удалится по таймеру")
                               : QStringLiteral("После закрытия это фото исчезнет"));
        }
    }
    void closeEvent(QCloseEvent *e) override
    {
        if (!m_timed && !m_fired) {
            m_fired = true;
            Core::instance()->call("media_viewed", {{"message_id", m_id}}, this, [this](const QJsonValue &, const CoreError &err) {
                if (!err.ok())
                    emit note(err.message);
            });
        }
        QWidget::closeEvent(e);
    }
    void keyPressEvent(QKeyEvent *e) override
    {
        if (e->key() == Qt::Key_Escape || e->key() == Qt::Key_Space || e->key() == Qt::Key_Return) {
            close();
            return;
        }
        QWidget::keyPressEvent(e);
    }
    // A click on the dark part of a photo is a way out; a video keeps its own clicks.
    void mousePressEvent(QMouseEvent *e) override
    {
        if (e->button() == Qt::LeftButton && !m_img.isNull())
            close();
        else
            QWidget::mousePressEvent(e);
    }

private:
    void blockCapture()
    {
#ifdef Q_OS_WIN
        // WDA_EXCLUDEFROMCAPTURE needs Windows 10 2004 or newer; WDA_MONITOR is the older way round.
        auto *hwnd = reinterpret_cast<HWND>(winId());
        m_blocked = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != FALSE
            || SetWindowDisplayAffinity(hwnd, WDA_MONITOR) != FALSE;
        if (!m_blocked)
            emit note(QStringLiteral("Эта Windows не может скрыть окно от съёмки экрана"));
#endif
    }

    QString m_id;
    QImage m_img;
    bool m_timed;
    bool m_blocked = false;
    bool m_fired = false;
};

// Opens the protected window and reports the core's refusals back into the chat.
SecureViewer *secureViewer(QWidget *host, const QJsonObject &m, MessageView *report)
{
    const bool timed = isTimed(m);
    auto *viewer = new SecureViewer(host, m.value("id").toString(), timed);
    QObject::connect(viewer, &SecureViewer::note, report, &MessageView::toast);
    if (timed) {
        Core::instance()->call("media_timer_start", {{"message_id", m.value("id")}}, viewer,
                               [viewer, report](const QJsonValue &v, const CoreError &e) {
            if (!e.ok()) {
                emit report->toast(e.message);
                viewer->close();
                return;
            }
            const auto deadline = qint64(v.toObject().value("expires_at").toDouble());
            QTimer::singleShot(int(qMax<qint64>(0, deadline - QDateTime::currentMSecsSinceEpoch())), viewer, &QWidget::close);
        });
    }
    return viewer;
}

} // namespace

QWidget *showViewOncePhoto(QWidget *host, const QImage &image, const QString &messageId, MessageView *report)
{
    auto *viewer = new SecureViewer(host, messageId);
    if (report)
        QObject::connect(viewer, &SecureViewer::note, report, &MessageView::toast);
    viewer->setPhoto(image);
    return viewer;
}

QString messageQuote(const QJsonObject &m)
{
    if (!hasHiddenText(m))
        return messageText(m);
    QString out;
    for (const auto &v : m.value("spans").toArray()) {
        const QJsonObject s = v.toObject();
        out += s.value("spoiler").toBool() ? QStringLiteral("███") : s.value("text").toString();
    }
    return out;
}

bool showPhotoFile(QWidget *host, const QString &path, std::function<void(PopupMenu *)> actions)
{
    if (!host)
        return false;
    const QImage img = viewerImage(path);
    if (img.isNull())
        return false;
    new PhotoViewer(host->window() ? host->window() : host, img, std::move(actions));
    return true;
}

void markAttachmentFromInternet(const QString &path)
{
    if (path.isEmpty())
        return;
#ifdef Q_OS_WIN
    const std::wstring adsPath = QDir::toNativeSeparators(path).toStdWString() + L":Zone.Identifier";
    HANDLE h = CreateFileW(adsPath.c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (h != INVALID_HANDLE_VALUE) {
        static constexpr char kZone[] = "[ZoneTransfer]\r\nZoneId=3\r\n";
        DWORD written = 0;
        WriteFile(h, kZone, sizeof(kZone) - 1, &written, nullptr);
        CloseHandle(h);
    }
#endif
}

namespace {

bool isDangerousAttachment(const QString &path)
{
    QString name = QFileInfo(path).fileName();
    while (name.endsWith(QLatin1Char('.')) || name.endsWith(QLatin1Char(' ')))
        name.chop(1);
    const int dot = name.lastIndexOf(QLatin1Char('.'));
    if (dot < 0)
        return false;
    const QString ext = name.mid(dot + 1).toLower();
    static const QSet<QString> kDangerous{
        QStringLiteral("exe"), QStringLiteral("msi"), QStringLiteral("msp"), QStringLiteral("bat"), QStringLiteral("cmd"),
        QStringLiteral("com"), QStringLiteral("scr"), QStringLiteral("pif"), QStringLiteral("lnk"), QStringLiteral("vbs"),
        QStringLiteral("vbe"), QStringLiteral("js"), QStringLiteral("jse"), QStringLiteral("wsf"), QStringLiteral("wsh"),
        QStringLiteral("hta"), QStringLiteral("ps1"), QStringLiteral("psm1"), QStringLiteral("psd1"), QStringLiteral("reg"),
        QStringLiteral("msc"), QStringLiteral("cpl"), QStringLiteral("jar"), QStringLiteral("dll"), QStringLiteral("url"),
        QStringLiteral("scf"), QStringLiteral("inf"), QStringLiteral("chm"), QStringLiteral("appref-ms"), QStringLiteral("application"),
    };
    return kDangerous.contains(ext);
}

} // namespace

void openDownloadedAttachment(const QString &path, const std::function<void(const QString &)> &toast)
{
    if (path.isEmpty())
        return;
    markAttachmentFromInternet(path);
#ifdef Q_OS_WIN
    if (isDangerousAttachment(path)) {
        if (toast)
            toast(QStringLiteral("Исполняемые и скриптовые файлы не запускаются напрямую — проверьте файл в проводнике"));
        wchar_t winDir[MAX_PATH];
        const UINT len = GetWindowsDirectoryW(winDir, MAX_PATH);
        const QString explorer = (len > 0 && len < MAX_PATH)
            ? QString::fromWCharArray(winDir, int(len)) + QStringLiteral("\\explorer.exe")
            : QStringLiteral("explorer.exe");
        QProcess::startDetached(explorer, {QStringLiteral("/select,") + QDir::toNativeSeparators(path)});
        return;
    }
#else
    Q_UNUSED(toast);
#endif
    QDesktopServices::openUrl(QUrl::fromLocalFile(path));
}

void closeMediaViewers(QWidget *window)
{
    if (!window)
        return;
    for (auto *viewer : window->findChildren<PhotoViewer *>(QString(), Qt::FindDirectChildrenOnly))
        viewer->close();
    for (auto *viewer : window->findChildren<VideoViewer *>(QString(), Qt::FindDirectChildrenOnly))
        viewer->close();
}

// ---- images ----

ImageCache *ImageCache::instance()
{
    static ImageCache *c = new ImageCache(qApp);
    return c;
}

ImageCache::ImageCache(QObject *parent)
    : QObject(parent)
    , m_thumbs(24 << 20)
    , m_full(64 << 20)
    , m_blur(24 << 20)
{
}

int ImageCache::pixmapCost(const QPixmap &px)
{
    if (px.isNull())
        return 1;
    const qint64 bytes = qint64(px.width()) * px.height() * (px.depth() > 0 ? px.depth() / 8 : 4);
    return int(qBound<qint64>(qint64(1), bytes, qint64(std::numeric_limits<int>::max() / 4)));
}

QPixmap ImageCache::thumb(const QJsonObject &m)
{
    const QString id = m.value("id").toString();
    if (const QPixmap *cached = m_thumbs.object(id))
        return *cached;
    QPixmap px;
    px.loadFromData(QByteArray::fromBase64(m.value("file").toObject().value("thumb").toString().toLatin1()));
    m_thumbs.insert(id, new QPixmap(px), pixmapCost(px));
    return px;
}

QPixmap ImageCache::blur(const QJsonObject &m, int level)
{
    static const int sides[3] = {12, 26, 56};
    const QString key = m.value("id").toString() + QStringLiteral("#b") + QString::number(level);
    if (const QPixmap *cached = m_blur.object(key))
        return *cached;
    // The poster is enough: while the picture is closed nothing sharper is asked for.
    const QPixmap px = spoiler::defocus(thumb(m), sides[qBound(0, level, 2)]);
    m_blur.insert(key, new QPixmap(px), pixmapCost(px));
    return px;
}

QPixmap ImageCache::poster(const QJsonObject &m)
{
    return isSpoiler(m) ? blur(m, 0) : thumb(m);
}

QPixmap ImageCache::full(const QJsonObject &m)
{
    const QString id = m.value("id").toString();
    if (const QPixmap *cached = m_full.object(id))
        return *cached;
    const qint64 now = QDateTime::currentMSecsSinceEpoch();
    // Large originals are fetched only on demand; failures retry after 30 s.
    if (m.value("file").toObject().value("size").toDouble() > 25e6 || now - m_pending.value(id, 0) < 30000)
        return {};
    m_pending.insert(id, now);
    Core::instance()->call("download_file", {{"message_id", id}}, this, [this, id](const QJsonValue &v, const CoreError &e) {
        if (!e.ok())
            return;
        QImageReader reader(v.toObject().value("path").toString());
        reader.setAutoTransform(true);
        const QSize sz = reader.size();
        if (sz.isValid() && qMax(sz.width(), sz.height()) > 1100)
            reader.setScaledSize(sz.scaled(1100, 1100, Qt::KeepAspectRatio));
        const QImage img = reader.read();
        if (img.isNull())
            return;
        const QPixmap px = QPixmap::fromImage(img);
        m_full.insert(id, new QPixmap(px), pixmapCost(px));
        m_pending.remove(id);
        emit changed();
    });
    return {};
}

// ---- model ----

QVariant MessageModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() >= m_items.size())
        return {};
    const MessageItem &it = m_items[index.row()];
    if (role == ItemRole)
        return QVariant::fromValue(static_cast<const void *>(&it));
    if (role == Qt::DisplayRole || role == Qt::AccessibleTextRole) {
        if (it.isDate)
            return dateTitle(it.date);
        const QJsonObject &m = it.msg;
        if (m.value("kind").toString() == "service")
            return messageText(m);
        QString s = m.value("sender_name").toString() + ", " + QDateTime::fromMSecsSinceEpoch(qint64(m.value("sent_at").toDouble())).toString("HH:mm") + ": ";
        if (isImage(m))
            s += QStringLiteral("фото. ");
        else if (isVideo(m))
            s += QStringLiteral("видео. ");
        else if (isVoice(m))
            s += QStringLiteral("голосовое сообщение, ") + clockText(qint64(m.value("file").toObject().value("duration").toDouble())) + QStringLiteral(". ");
        else if (isCircle(m))
            s += QStringLiteral("видеосообщение, ") + clockText(qint64(m.value("file").toObject().value("duration").toDouble())) + QStringLiteral(". ");
        else if (m.value("kind").toString() == "file")
            s += QStringLiteral("файл ") + m.value("file").toObject().value("name").toString() + ". ";
        else if (m.value("kind").toString() == "poll")
            s += QStringLiteral("опрос. ");
        s += spokenText(m);
        if (bool has = false; isVoice(m) || isCircle(m)) {
            const QString t = transcriptOf(m, &has);
            if (has && !t.isEmpty())
                s += QStringLiteral(" Текст: ") + t;
        }
        const QString st = statusText(m);
        if (m.value("outgoing").toBool() && !st.isEmpty())
            s += ". " + st;
        if (group && m.value("outgoing").toBool()) {
            const int readers = m.value("read_count").toInt();
            if (readers > 0)
                s += QStringLiteral(". Прочитали: %1").arg(readers);
        }
        return s;
    }
    return {};
}

void MessageModel::clear()
{
    beginResetModel();
    m_messages.clear();
    m_items.clear();
    m_appear.clear();
    m_react.clear();
    m_gone.clear();
    endResetModel();
}

qint64 MessageModel::oldestLocalId() const
{
    return m_messages.isEmpty() ? std::numeric_limits<qint64>::max() : qint64(m_messages.first().value("local_id").toDouble());
}

QStringList MessageModel::merge(const QList<QJsonObject> &page, bool animateNew, bool older)
{
    const qint64 newest = m_messages.isEmpty() ? -1 : qint64(m_messages.last().value("local_id").toDouble());
    if (!older) {
        QSet<QString> ids;
        for (const auto &m : page)
            ids.insert(m.value("id").toString());
        const qint64 oldest = page.isEmpty() ? 0 : qint64(page.first().value("local_id").toDouble());
        // A message that disappeared stays for the length of its farewell, then leaves for good.
        QList<QJsonObject> keep;
        for (const auto &m : m_messages) {
            const QString id = m.value("id").toString();
            const bool dropped = qint64(m.value("local_id").toDouble()) >= oldest && !ids.contains(id);
            if (!dropped) {
                keep << m;
            } else if (Theme::ms(int(kGoneMs)) > 0) {
                if (!m_gone.contains(id))
                    m_gone.insert(id, clockMs());
                keep << m;
            }
        }
        m_messages = keep;
    }
    QHash<QString, int> pos;
    for (int i = 0; i < m_messages.size(); ++i)
        pos.insert(m_messages[i].value("id").toString(), i);
    QStringList appended;
    for (const auto &m : page) {
        const QString id = m.value("id").toString();
        auto it = pos.find(id);
        if (it != pos.end()) {
            if (m_messages[*it].value("reactions") != m.value("reactions"))
                m_react.insert(id, clockMs());
            m_messages[*it] = m;
            continue;
        }
        m_messages << m;
        if (qint64(m.value("local_id").toDouble()) > newest) {
            appended << id;
            if (animateNew && newest >= 0 && Theme::ms(220) > 0)
                m_appear.insert(id, clockMs());
        }
    }
    std::sort(m_messages.begin(), m_messages.end(),
              [](const QJsonObject &a, const QJsonObject &b) { return a.value("local_id").toDouble() < b.value("local_id").toDouble(); });
    rebuild();
    return appended;
}

void MessageModel::setFlat(const QList<QJsonObject> &list)
{
    m_messages = list;
    std::sort(m_messages.begin(), m_messages.end(),
              [](const QJsonObject &a, const QJsonObject &b) { return a.value("local_id").toDouble() < b.value("local_id").toDouble(); });
    m_appear.clear();
    m_gone.clear();
    rebuild();
}

bool MessageModel::finishGone()
{
    if (m_gone.isEmpty())
        return false;
    const qint64 now = clockMs();
    QStringList done;
    for (auto it = m_gone.constBegin(); it != m_gone.constEnd(); ++it)
        if (now - it.value() >= kGoneMs)
            done << it.key();
    if (done.isEmpty())
        return false;
    for (const QString &id : done)
        m_gone.remove(id);
    m_messages.removeIf([&](const QJsonObject &m) { return done.contains(m.value("id").toString()); });
    rebuild();
    return true;
}

void MessageModel::rebuild()
{
    beginResetModel();
    m_items.clear();
    QDate last;
    for (int i = 0; i < m_messages.size(); ++i) {
        const QJsonObject &m = m_messages[i];
        const QDateTime t = QDateTime::fromMSecsSinceEpoch(qint64(m.value("sent_at").toDouble()));
        if (t.date() != last) {
            MessageItem d;
            d.isDate = true;
            d.date = t.date();
            m_items << d;
            last = t.date();
        }
        MessageItem it;
        it.msg = m;
        it.appearAt = m_appear.value(m.value("id").toString(), -1);
        it.reactAt = m_react.value(m.value("id").toString(), -1);
        it.goneAt = m_gone.value(m.value("id").toString(), -1);
        if (!flat && !m_items.isEmpty() && !m_items.last().isDate && m_items.last().msg.value("kind") != "service" && m.value("kind") != "service") {
            const QJsonObject &prev = m_items.last().msg;
            const bool same = prev.value("sender_user_id") == m.value("sender_user_id") && prev.value("outgoing") == m.value("outgoing") &&
                              qAbs(m.value("sent_at").toDouble() - prev.value("sent_at").toDouble()) < 5 * 60 * 1000;
            if (same) {
                it.groupStart = false;
                m_items.last().groupEnd = false;
            }
        }
        m_items << it;
    }
    endResetModel();
}

// ---- delegate ----

MessageLayout MessageDelegate::layout(const MessageItem &it, qreal width, bool group)
{
    MessageLayout L;
    if (it.isDate) {
        L.height = 52;
        return L;
    }
    const QJsonObject &m = it.msg;
    if (m.value("kind").toString() == "service") {
        // One centered line about members; long ones wrap on the paint side by eliding.
        L.height = 38;
        return L;
    }
    const bool out = m.value("outgoing").toBool();
    const bool showAvatar = group && !out;
    const qreal pad = width < 560 ? 12 : 24;
    const qreal colW = qMin(width - 2 * pad, 820.0);
    const qreal colX = (width - colW) / 2;
    const qreal avatarCol = showAvatar ? 40 : 0;
    const qreal maxBubble = qMin((colW - avatarCol) * 0.78, 560.0);
    const qreal inner = maxBubble - 2 * kPadH;

    qreal y = it.groupStart ? 10 : 3;
    if (group && !out && it.groupStart) {
        L.name = QRectF(colX + avatarCol + 12, y, maxBubble, 20);
        y += 20;
    }
    qreal w = 0, h = kPadTop;
    const QJsonValue fwd = m.value("fwd");
    if (fwd.isObject()) {
        L.fwd = QRectF(0, h, qMin(inner, 320.0), 20);
        w = qMax(w, L.fwd.width());
        h += 24;
    }
    const QJsonValue reply = m.value("reply_to");
    if (reply.isObject()) {
        L.reply = QRectF(0, h, qMin(inner, 320.0), 40);
        w = qMax(w, L.reply.width());
        h += 46;
    }
    const QString kind = m.value("kind").toString();
    const QString text = messageText(m);
    if (isImage(m) || isVideo(m)) {
        const QJsonObject f = m.value("file").toObject();
        qreal iw = f.value("width").toDouble(), ih = f.value("height").toDouble();
        if (iw <= 0 || ih <= 0)
            iw = 4, ih = 3;
        const qreal s = qMin(qMin(maxBubble - 8, 340.0) / iw, 360.0 / ih);
        const qreal top = L.reply.isNull() && L.fwd.isNull() ? 4 : h;
        L.image = QRectF(0, top, qMax(140.0, iw * s), qMax(90.0, ih * s));
        w = qMax(w, L.image.width() + 8 - 2 * kPadH);
        h = top + L.image.height() + 6;
    } else if (isCircle(m)) {
        const qreal side = qMin(maxBubble - 8, 240.0);
        const qreal top = L.reply.isNull() && L.fwd.isNull() ? 4 : h;
        L.circle = QRectF(0, top, side, side);
        w = qMax(w, side + 8 - 2 * kPadH);
        h = top + side + 6;
    } else if (isVoice(m)) {
        L.voice = QRectF(0, h + 3, qMin(inner, 300.0), 48);
        w = qMax(w, L.voice.width());
        h += 56;
    } else if (kind == "file") {
        L.file = QRectF(0, h + 3, qMin(inner, 300.0), 62);
        w = qMax(w, L.file.width());
        h += 70;
    }
    if (isVoice(m) || isCircle(m)) {
        const qreal tw = isVoice(m) ? L.voice.width() : qMin(inner, qMax(L.circle.width(), 200.0));
        bool has = false;
        const QString t = transcriptOf(m, &has);
        if (has) {
            const QString shown = t.isEmpty() ? QStringLiteral("Речь не найдена") : t;
            const qreal th = QFontMetricsF(transcriptFont()).boundingRect(QRectF(0, 0, tw, 1e6), Qt::TextWordWrap, shown).height();
            L.transcript = QRectF(0, h, tw, th);
            h += th + 4;
        } else {
            L.transBtn = QRectF(0, h, qMin(tw, 190.0), 24);
            h += 28;
        }
        w = qMax(w, tw);
    }
    if (kind == "poll") {
        const qreal pw = qMin(inner, 320.0);
        const QRectF br = QFontMetricsF(pollFont()).boundingRect(QRectF(0, 0, pw, 1e6), Qt::TextWordWrap, text);
        L.text = QRectF(0, h, pw, br.height());
        h += br.height() + 2;
        L.pollInfo = QRectF(0, h, pw, 18);
        h += 24;
        for (int i = 0; i < m.value("poll").toObject().value("options").toArray().size(); ++i) {
            L.options << QRectF(0, h, pw, 40);
            h += 42;
        }
        w = qMax(w, pw);
    } else if (kind == "call") {
        const qreal cw = qMin(inner, 48 + QFontMetricsF(Theme::instance()->font(14.5, QFont::DemiBold)).horizontalAdvance(text) + 2);
        L.call = QRectF(0, h + 2, cw, 38);
        w = qMax(w, cw);
        h += 44;
    } else if (const int n = bigEmojiCount(m); n > 0) {
        const QFontMetricsF bf(bigEmojiFont(n));
        L.big = true;
        // Animated emoji take the place of the text; the row keeps the height of the text either way.
        const int moving = int(animatedemoji::keysOf(text).size());
        const qreal tw = moving > 0 ? moving * animatedemoji::drawSize(moving) + (moving - 1) * 4 + 4 : bf.horizontalAdvance(text) + 4;
        L.text = QRectF(0, h, tw, bf.height());
        w = qMax(w, L.text.width());
        h += L.text.height() + 2;
    } else if (!text.isEmpty()) {
        QTextDocument *d = textDoc(m);
        L.text = QRectF(0, h, mathtext::fit(d, inner), d->size().height());
        w = qMax(w, L.text.width());
        h += L.text.height() + 2;
    }
    const QJsonArray reacts = m.value("reactions").toArray();
    if (!reacts.isEmpty()) {
        const QFontMetricsF rf(reactFont());
        const qreal rowW = qMax(inner, 160.0);
        qreal rx = 0;
        h += 4;
        for (const auto &v : reacts) {
            const QJsonObject r = v.toObject();
            const qreal cw = rf.horizontalAdvance(r.value("emoji").toString() + " " + QString::number(r.value("count").toInt())) + 20;
            if (rx > 0 && rx + cw > rowW) {
                rx = 0;
                h += 30;
            }
            L.reacts << QRectF(rx, h, cw, 26);
            rx += cw + 6;
            w = qMax(w, rx - 6);
        }
        h += 30;
    }
    const QFontMetricsF mf(metaFont());
    const QString time = QDateTime::fromMSecsSinceEpoch(qint64(m.value("sent_at").toDouble())).toString("HH:mm");
    const QString stamp = (m.value("edited").toBool() ? QStringLiteral("изменено ") : QString()) + time;
    qreal metaW = mf.horizontalAdvance(stamp) + (out ? 24 : 0);
    if (out && group && m.value("read_count").toInt() > 0)
        metaW += mf.horizontalAdvance(QString::number(m.value("read_count").toInt())) + 4;
    L.meta = QRectF(0, h, metaW, 16);
    w = qMax(w, metaW);
    h += 16 + kPadBottom;

    const qreal bw = w + 2 * kPadH;
    const qreal bx = out ? colX + colW - bw : colX + avatarCol;
    L.bubble = QRectF(bx, y, bw, h);
    auto place = [&](QRectF &r, bool alignRight) {
        if (r.isNull())
            return;
        const qreal x = alignRight ? L.bubble.right() - kPadH - r.width() : L.bubble.left() + kPadH;
        r.moveTo(x, y + r.top());
    };
    place(L.fwd, false);
    place(L.reply, false);
    place(L.file, false);
    place(L.voice, false);
    place(L.transBtn, false);
    place(L.transcript, false);
    place(L.text, false);
    place(L.call, false);
    place(L.pollInfo, false);
    for (QRectF &o : L.options)
        place(o, false);
    place(L.meta, true);
    for (QRectF &r : L.reacts)
        r.moveTo(L.bubble.left() + kPadH + r.left(), y + r.top());
    if (!L.image.isNull())
        L.image.moveTo(L.bubble.left() + 4, y + L.image.top());
    if (!L.circle.isNull())
        L.circle.moveTo(L.bubble.left() + 4, y + L.circle.top());
    if (!L.voice.isNull()) {
        L.play = QRectF(L.voice.left(), L.voice.top() + 4, 40, 40);
        L.speed = QRectF(L.voice.right() - 44, L.voice.top() + 4, 44, 22);
        const qreal wx = L.play.right() + 10;
        L.wave = QRectF(wx, L.voice.top() + 4, L.voice.right() - 50 - wx, 26);
        L.duration = QRectF(wx, L.voice.top() + 30, L.wave.width(), 16);
    }
    if (!L.file.isNull())
        L.download = QRectF(L.file.right() - 36, L.file.center().y() - 18, 36, 36);
    if (showAvatar && it.groupEnd)
        L.avatar = QRectF(colX, L.bubble.bottom() - 30, 30, 30);
    y += h;
    if (m.value("status").toString() == "failed") {
        L.retry = QRectF(out ? L.bubble.right() - 260 : L.bubble.left(), y + 4, 260, 20);
        y += 26;
    }
    L.height = y + (it.groupEnd ? 6 : 0);
    return L;
}

QSize MessageDelegate::sizeHint(const QStyleOptionViewItem &opt, const QModelIndex &index) const
{
    const auto *it = static_cast<const MessageItem *>(index.data(MessageModel::ItemRole).value<const void *>());
    const auto *model = static_cast<const MessageModel *>(index.model());
    const qreal width = opt.widget ? static_cast<const QListView *>(opt.widget)->viewport()->width() : opt.rect.width();
    qreal h = layout(*it, width, model->group && !model->flat).height;
    // A row on its way out closes under itself, so the history slides together instead of jumping.
    if (it->goneAt >= 0) {
        const qreal t = qBound(0.0, (clockMs() - it->goneAt) / kGoneMs, 1.0);
        h *= 1 - Theme::surfaceEasing().valueForProgress(qBound(0.0, (t - 0.35) / 0.65, 1.0));
    }
    return {int(width), int(std::ceil(h))};
}

void MessageDelegate::paint(QPainter *p, const QStyleOptionViewItem &opt, const QModelIndex &index) const
{
    const Palette &c = Theme::p();
    const auto *it = static_cast<const MessageItem *>(index.data(MessageModel::ItemRole).value<const void *>());
    const auto *model = static_cast<const MessageModel *>(index.model());
    p->save();
    p->setRenderHint(QPainter::Antialiasing);
    p->translate(opt.rect.topLeft());
    const qreal width = opt.rect.width();

    if (it->isDate) {
        p->setFont(Theme::instance()->font(12));
        const QString t = dateTitle(it->date);
        const qreal tw = QFontMetricsF(p->font()).horizontalAdvance(t);
        const qreal cy = 30;
        p->setPen(QPen(c.border, 1));
        p->drawLine(QPointF(width / 2 - tw / 2 - 52, cy), QPointF(width / 2 - tw / 2 - 12, cy));
        p->drawLine(QPointF(width / 2 + tw / 2 + 12, cy), QPointF(width / 2 + tw / 2 + 52, cy));
        p->setPen(c.muted);
        p->drawText(QRectF(0, cy - 10, width, 20), Qt::AlignCenter, t);
        p->restore();
        return;
    }

    const QJsonObject &m = it->msg;
    if (m.value("kind").toString() == "service") {
        p->setFont(Theme::instance()->font(12.5));
        const qreal maxW = qMin(width - 48, 640.0);
        const QString t = QFontMetricsF(p->font()).elidedText(messageText(m), Qt::ElideRight, maxW - 28);
        const qreal tw = QFontMetricsF(p->font()).horizontalAdvance(t) + 28;
        const QRectF pill((width - tw) / 2, 7, tw, 24);
        p->setPen(Qt::NoPen);
        p->setBrush(c.selected);
        p->drawRoundedRect(pill, 12, 12);
        p->setPen(c.muted);
        p->drawText(pill, Qt::AlignCenter, t);
        p->restore();
        return;
    }
    const MessageLayout L = layout(*it, width, model->group && !model->flat);
    const bool out = m.value("outgoing").toBool();
    const auto *view = qobject_cast<const MessageView *>(parent());
    const bool checking = view && view->checkMode();
    const bool checked = checking && view->isChecked(m.value("id").toString());
    if (checked)
        p->fillRect(QRectF(0, 0, width, opt.rect.height()), QColor(c.accent.red(), c.accent.green(), c.accent.blue(), 22));
    if (const qreal f = view ? view->flashOf(m.value("id").toString()) : 0; f > 0)
        p->fillRect(QRectF(0, 0, width, opt.rect.height()), QColor(c.accent.red(), c.accent.green(), c.accent.blue(), int(60 * f)));

    if (it->appearAt >= 0) {
        const qreal t = qBound(0.0, (clockMs() - it->appearAt) / kAppearMs, 1.0);
        if (t < 1) {
            const qreal e = Theme::surfaceEasing().valueForProgress(t);
            p->setOpacity(t);
            const QPointF anchor = out ? L.bubble.bottomRight() : L.bubble.bottomLeft();
            p->translate(0, (1 - e) * 10);
            p->translate(anchor);
            p->scale(0.985 + 0.015 * e, 0.985 + 0.015 * e);
            p->translate(-anchor);
        }
    }

    // The farewell of a deleted message: it fades, drifts to its own side and shrinks a little.
    qreal goneT = -1;
    if (it->goneAt >= 0) {
        goneT = qBound(0.0, (clockMs() - it->goneAt) / kGoneMs, 1.0);
        const qreal fade = qBound(0.0, goneT / 0.5, 1.0);
        p->setOpacity(1 - fade);
        p->translate((out ? 1 : -1) * 24 * fade, 0);
        p->translate(L.bubble.center());
        p->scale(1 - 0.1 * fade, 1 - 0.1 * fade);
        p->translate(-L.bubble.center());
    }

    if (!L.name.isNull()) {
        p->setFont(Theme::instance()->font(12.5, QFont::DemiBold));
        const QColor chosen = profilestyle::nameOn(m.value("sender_color").toString(), c.canvas);
        p->setPen(chosen.isValid() ? chosen : c.accent);
        const QString name = m.value("sender_name").toString();
        p->drawText(L.name, Qt::AlignLeft | Qt::AlignVCenter, name);
        const QString tag = m.value("sender_tag").toString();
        if (!tag.isEmpty()) {
            p->setFont(Theme::instance()->font(12));
            p->setPen(c.muted);
            const qreal nx = QFontMetricsF(Theme::instance()->font(12.5, QFont::DemiBold)).horizontalAdvance(name) + 8;
            p->drawText(L.name.adjusted(nx, 0, 0, 0), Qt::AlignLeft | Qt::AlignVCenter, tag);
        }
    }
    if (!L.avatar.isNull())
        ui::paintAvatar(p, L.avatar, m.value("sender_name").toString(), m.value("sender_user_id").toString(), m.value("sender_avatar_path").toString());

    const qreal R = 18, r = 6;
    const QPainterPath bubble = out ? ui::roundedPath(L.bubble, R, it->groupStart ? R : r, r, R)
                                    : ui::roundedPath(L.bubble, it->groupStart ? R : r, R, R, r);
    const bool undecryptable = m.value("kind").toString() == "undecryptable";
    if (!L.big) {
        // The bubble is a plate like the rest of the window: light along its top edge and a
        // hairline border keep it apart from the history behind it instead of looking like a
        // coloured sticker.
        paintPlatePath(*p, bubble, out ? c.outgoing : c.raised);
        if (undecryptable) {
            p->setPen(QPen(c.warning, 1, Qt::DashLine));
            p->setBrush(Qt::NoBrush);
            p->drawPath(bubble);
        }
    }
    if (opt.state & QStyle::State_Selected) {
        p->setPen(QPen(c.accent, 2));
        p->setBrush(Qt::NoBrush);
        p->drawPath(bubble);
    }
    const bool tinted = out && !L.big;
    const QColor fg = tinted ? c.onOutgoing : (undecryptable ? c.warning : c.text);
    const QColor meta = tinted ? c.outgoingMuted : c.muted;

    if (!L.fwd.isNull()) {
        const QColor fc = out ? c.onOutgoing : c.accent;
        p->setPen(Qt::NoPen);
        p->setBrush(fc);
        p->drawRoundedRect(QRectF(L.fwd.left(), L.fwd.top() + 2, 3, L.fwd.height() - 4), 1.5, 1.5);
        p->setFont(Theme::instance()->font(12.5, QFont::DemiBold));
        p->setPen(fc);
        p->drawText(L.fwd.adjusted(10, 0, -6, 0), Qt::AlignLeft | Qt::AlignVCenter,
                    QFontMetricsF(p->font()).elidedText(QStringLiteral("Переслано: ") + m.value("fwd").toObject().value("name").toString(), Qt::ElideRight, L.fwd.width() - 16));
    }
    if (!L.reply.isNull()) {
        const QJsonObject rep = m.value("reply_to").toObject();
        p->setPen(Qt::NoPen);
        p->setBrush(out ? QColor(255, 255, 255, 40) : c.surface);
        p->drawRoundedRect(L.reply, 8, 8);
        p->setBrush(out ? c.onOutgoing : c.accent);
        p->drawRoundedRect(QRectF(L.reply.left(), L.reply.top(), 3, L.reply.height()), 1.5, 1.5);
        p->setFont(Theme::instance()->font(12.5, QFont::DemiBold));
        // The quoted person's own colour, read against the block it sits in.
        const QColor quoted = profilestyle::nameOn(rep.value("sender_color").toString(), out ? c.outgoing : c.surface);
        p->setPen(quoted.isValid() ? quoted : (out ? c.onOutgoing : c.accent));
        p->drawText(L.reply.adjusted(10, 3, -8, -20), Qt::AlignLeft | Qt::AlignVCenter, rep.value("sender_name").toString());
        p->setFont(Theme::instance()->font(13));
        p->setPen(meta);
        const QString rt = rep.value("kind").toString() == "file" ? QStringLiteral("Файл") : rep.value("text").toString().simplified();
        p->drawText(L.reply.adjusted(10, 19, -8, -3), Qt::AlignLeft | Qt::AlignVCenter,
                    QFontMetricsF(p->font()).elidedText(rt, Qt::ElideRight, L.reply.width() - 18));
    }

    if (!L.voice.isNull()) {
        const QString id = m.value("id").toString();
        const Playback *pb = Playback::instance();
        const Playback::State st = pb->state(id);
        const QJsonObject f = m.value("file").toObject();
        const QColor strong = out ? c.onOutgoing : c.accent;
        p->setPen(Qt::NoPen);
        p->setBrush(strong);
        p->drawEllipse(L.play);
        const QColor glyph = out ? c.outgoing : c.onAccent;
        if (st == Playback::State::Loading) {
            p->setPen(QPen(glyph, 2.4, Qt::SolidLine, Qt::RoundCap));
            p->setBrush(Qt::NoBrush);
            p->drawArc(L.play.adjusted(10, 10, -10, -10), int((clockMs() % 900) / 900.0 * 360 * 16), 100 * 16);
        } else {
            ui::paintIcon(p, QRectF(L.play.center().x() - 10 + (st == Playback::State::Playing ? 0 : 1), L.play.center().y() - 10, 20, 20),
                          st == Playback::State::Playing ? "pause" : "play", glyph, 1.4);
        }
        const QByteArray bars = QByteArray::fromBase64(f.value("wave").toString().toLatin1());
        const int n = qMax(8, int(L.wave.width() / 5));
        const qreal done = pb->progress(id);
        for (int i = 0; i < n; ++i) {
            int v = 40;
            if (!bars.isEmpty()) {
                // The loudest bar among those that fall on this slot, so peaks stay visible.
                const int a = int(qint64(i) * bars.size() / n), b = qMax(a + 1, int(qint64(i + 1) * bars.size() / n));
                v = 0;
                for (int k = a; k < b && k < bars.size(); ++k)
                    v = qMax(v, int(quint8(bars[k])));
            }
            const qreal bh = 4 + v / 255.0 * (L.wave.height() - 4);
            const bool played = (i + 0.5) / n <= done;
            QColor bc = played ? strong : meta;
            if (!played)
                bc.setAlpha(150);
            p->setPen(Qt::NoPen);
            p->setBrush(bc);
            p->drawRoundedRect(QRectF(L.wave.left() + i * 5, L.wave.center().y() - bh / 2, 3, bh), 1.5, 1.5);
        }
        const qint64 total = qint64(f.value("duration").toDouble());
        p->setFont(Theme::instance()->font(12));
        p->setPen(meta);
        p->drawText(L.duration, Qt::AlignLeft | Qt::AlignVCenter,
                    st == Playback::State::Playing || st == Playback::State::Paused ? clockText(pb->positionMs(id)) + QStringLiteral(" / ") + clockText(total) : clockText(total));
        if (st == Playback::State::Playing || st == Playback::State::Paused) {
            p->setPen(Qt::NoPen);
            QColor chip = strong;
            chip.setAlpha(out ? 60 : 34);
            p->setBrush(chip);
            p->drawRoundedRect(L.speed, 11, 11);
            p->setFont(Theme::instance()->font(12, QFont::DemiBold));
            p->setPen(strong);
            const double sp = pb->speed();
            p->drawText(L.speed, Qt::AlignCenter, sp == 1.0 ? QStringLiteral("1×") : sp == 1.5 ? QStringLiteral("1,5×") : QStringLiteral("2×"));
        }
    }

    if (!L.circle.isNull()) {
        const QString id = m.value("id").toString();
        const Playback *pb = Playback::instance();
        const Playback::State st = pb->state(id);
        const QImage frame = pb->circleFrame(id);
        QPixmap px = frame.isNull() ? ImageCache::instance()->thumb(m) : QPixmap::fromImage(frame);
        p->save();
        QPainterPath clip;
        clip.addEllipse(L.circle);
        p->setClipPath(clip);
        p->fillRect(L.circle, c.selected);
        if (!px.isNull()) {
            p->setRenderHint(QPainter::SmoothPixmapTransform);
            const qreal k = qMax(L.circle.width() / px.width(), L.circle.height() / px.height());
            const QSizeF src = L.circle.size() / k;
            p->drawPixmap(L.circle, px, QRectF(QPointF((px.width() - src.width()) / 2, (px.height() - src.height()) / 2), src));
        }
        if (st != Playback::State::Playing) {
            const QPointF mid = L.circle.center();
            p->setPen(Qt::NoPen);
            p->setBrush(QColor(0, 0, 0, 130));
            p->drawEllipse(mid, 26, 26);
            if (st == Playback::State::Loading) {
                p->setPen(QPen(Qt::white, 2.6, Qt::SolidLine, Qt::RoundCap));
                p->setBrush(Qt::NoBrush);
                p->drawArc(QRectF(mid.x() - 11, mid.y() - 11, 22, 22), int((clockMs() % 900) / 900.0 * 360 * 16), 100 * 16);
            } else {
                p->setBrush(Qt::white);
                p->drawPolygon(QPolygonF({QPointF(mid.x() - 7, mid.y() - 12), QPointF(mid.x() + 13, mid.y()), QPointF(mid.x() - 7, mid.y() + 12)}));
            }
        }
        p->restore();
        if (st == Playback::State::Playing || st == Playback::State::Paused) {
            p->setPen(QPen((out ? c.onOutgoing : c.accent), 3, Qt::SolidLine, Qt::RoundCap));
            p->setBrush(Qt::NoBrush);
            p->drawArc(L.circle.adjusted(1.5, 1.5, -1.5, -1.5), 90 * 16, int(-pb->progress(id) * 360 * 16));
        }
        const qint64 total = qint64(m.value("file").toObject().value("duration").toDouble());
        if (total > 0 || st != Playback::State::Idle) {
            p->setFont(Theme::instance()->font(12, QFont::DemiBold));
            const QString length = st == Playback::State::Idle || st == Playback::State::Loading ? clockText(total) : clockText(pb->positionMs(id));
            const QRectF pill(L.circle.left() + 12, L.circle.bottom() - 34, QFontMetricsF(p->font()).horizontalAdvance(length) + 16, 22);
            p->setPen(Qt::NoPen);
            p->setBrush(QColor(0, 0, 0, 150));
            p->drawRoundedRect(pill, 11, 11);
            p->setPen(Qt::white);
            p->drawText(pill, Qt::AlignCenter, length);
        }
    }

    if (!L.transBtn.isNull()) {
        const Transcriber::Status ts = Transcriber::instance()->status(m.value("id").toString());
        const QString label = ts.phase == Transcriber::Phase::Model ? QStringLiteral("Скачиваем модель… %1%").arg(ts.percent)
            : ts.phase == Transcriber::Phase::Working                ? QStringLiteral("Расшифровываем…")
                                                                     : QStringLiteral("Расшифровать");
        const QColor strong = out ? c.onOutgoing : c.accent;
        ui::paintIcon(p, QRectF(L.transBtn.left(), L.transBtn.center().y() - 8, 16, 16), "transcript", strong, 1.8);
        p->setFont(Theme::instance()->font(13, QFont::DemiBold));
        p->setPen(strong);
        p->drawText(L.transBtn.adjusted(22, 0, 0, 0), Qt::AlignLeft | Qt::AlignVCenter, QFontMetricsF(p->font()).elidedText(label, Qt::ElideRight, L.transBtn.width() - 22));
    }
    if (!L.transcript.isNull()) {
        bool has = false;
        const QString t = transcriptOf(m, &has);
        p->setFont(transcriptFont());
        p->setPen(t.isEmpty() ? meta : fg);
        p->drawText(L.transcript, Qt::TextWordWrap, t.isEmpty() ? QStringLiteral("Речь не найдена") : t);
    }

    if (!L.file.isNull()) {
        const QJsonObject f = m.value("file").toObject();
        const QRectF tile(L.file.left(), L.file.top() + 2, 46, 56);
        p->setPen(Qt::NoPen);
        p->setBrush(out ? QColor(255, 255, 255, 46) : (Theme::instance()->isDark() ? c.selected : c.selected));
        p->drawRoundedRect(tile, 10, 10);
        ui::paintIcon(p, QRectF(tile.center().x() - 10, tile.top() + 9, 20, 20), "file", out ? c.onOutgoing : c.accent);
        const QString ext = f.value("name").toString().contains('.') ? f.value("name").toString().section('.', -1).toUpper().left(4) : QString();
        p->setFont(Theme::instance()->font(9.5, QFont::Bold));
        p->setPen(out ? c.onOutgoing : c.accent);
        p->drawText(QRectF(tile.left(), tile.bottom() - 20, tile.width(), 14), Qt::AlignCenter, ext);
        const qreal tx = tile.right() + 12;
        const qreal tw = L.download.left() - 8 - tx;
        p->setFont(Theme::instance()->font(14, QFont::DemiBold));
        p->setPen(fg);
        const QString name = QFontMetricsF(p->font()).elidedText(f.value("name").toString(), Qt::ElideMiddle, tw);
        p->drawText(QRectF(tx, L.file.top() + 8, tw, 22), Qt::AlignLeft | Qt::AlignVCenter, name);
        p->setFont(Theme::instance()->font(12.5));
        p->setPen(meta);
        QString sub = sizeText(qint64(f.value("size").toDouble())) + QStringLiteral(" · ") + kindText(f.value("mime").toString(), f.value("name").toString());
        p->drawText(QRectF(tx, L.file.top() + 32, tw, 20), Qt::AlignLeft | Qt::AlignVCenter, QFontMetricsF(p->font()).elidedText(sub, Qt::ElideRight, tw));
        p->setPen(QPen(out ? QColor(255, 255, 255, 110) : c.border, 1));
        p->setBrush(Qt::NoBrush);
        p->drawEllipse(L.download.adjusted(2, 2, -2, -2));
        ui::paintIcon(p, L.download.adjusted(9, 9, -9, -9), f.value("downloaded").toBool() ? "forward" : "download", fg);
    }

    if (!L.image.isNull()) {
        // A video shows only its first frame; the file itself is fetched when it is played.
        // A view-once file shows nothing of itself; a hidden one lies under a cover of defocus and dust.
        const bool timed = isTimed(m), covered = isOnce(m) || timed, seen = isViewed(m);
        const bool hidden = isHiddenMedia(m), closed = isSpoiler(m);
        const QString id = m.value("id").toString();
        const qreal reveal = view ? view->revealOf(id, closed) : (closed ? 0.0 : 1.0);
        QPixmap px;
        if (!covered) {
            px = isVideo(m) ? QPixmap() : ImageCache::instance()->full(m);
            if (px.isNull())
                px = ImageCache::instance()->thumb(m);
        }
        p->save();
        QPainterPath clip;
        clip.addRoundedRect(L.image, 14, 14);
        p->setClipPath(clip);
        p->fillRect(L.image, covered ? QColor(16, 23, 34) : c.selected);
        auto cover = [&](QPainter &pp, const QPixmap &src, const QRectF &dst) {
            if (src.isNull())
                return;
            // Cover the frame, cropping the overflow evenly.
            pp.setRenderHint(QPainter::SmoothPixmapTransform);
            const qreal k = qMax(dst.width() / src.width(), dst.height() / src.height());
            const QSizeF part = dst.size() / k;
            pp.drawPixmap(dst, src, QRectF(QPointF((src.width() - part.width()) / 2, (src.height() - part.height()) / 2), part));
        };
        cover(*p, px, L.image);
        if (hidden && !covered && reveal < 1) {
            auto drawCover = [&](QPainter &q, const QRectF &r) {
                const QSizeF big = r.size() * 1.05;
                cover(q, ImageCache::instance()->blur(m, 0),
                      QRectF(r.center() - QPointF(big.width() / 2, big.height() / 2), big));
                q.fillRect(r, QColor(5, 7, 12, 52));
                spoiler::dust(q, r, quint32(qHash(id)), 1, 0);
            };
            if (reveal > 0) {
                // Mask only the opaque cover. The original below it is never erased.
                const QRectF local(QPointF(0, 0), L.image.size());
                const qreal dpr = p->device()->devicePixelRatioF();
                QImage buf(QSize(qCeil(local.width() * dpr), qCeil(local.height() * dpr)), QImage::Format_ARGB32_Premultiplied);
                buf.setDevicePixelRatio(dpr);
                buf.fill(Qt::transparent);
                QPainter q(&buf);
                drawCover(q, local);
                spoiler::maskCover(q, local, view ? view->revealOrigin(id) : QPointF(0.5, 0.5),
                                   reveal, !view || view->revealOpening(id));
                q.end();
                p->drawImage(L.image, buf);
            } else {
                drawCover(*p, L.image);
            }
        }
        if (covered) {
            const QPointF mid = L.image.center();            p->setRenderHint(QPainter::Antialiasing);
            p->setPen(Qt::NoPen);
            p->setBrush(QColor(255, 255, 255, 50));
            p->drawEllipse(mid, 20, 20);
            p->setFont(Theme::instance()->font(15, QFont::DemiBold));
            p->setPen(Qt::white);
            p->drawText(QRectF(mid.x() - 20, mid.y() - 24, 40, 48), Qt::AlignCenter, timed ? QStringLiteral("◷") : QStringLiteral("1"));
            const QString line = seen ? (m.value("file").toObject().value("shot").toBool()
                                             ? QStringLiteral("Скриншот сделан · Просмотрено")
                                             : QStringLiteral("Просмотрено"))
                                      : (isVideo(m) ? QStringLiteral("Видео") : QStringLiteral("Фото"))
                                        + (timed ? QStringLiteral(" · таймер") : QString());
            p->setFont(Theme::instance()->font(12.5));
            p->drawText(QRectF(L.image.left(), mid.y() + 26, L.image.width(), 20), Qt::AlignHCenter, line);
            // A view-once file carries no poster by contract, so its cover is the same living
            // dust over the dark plate: the hidden-media gesture, without pretending content.
            if (!seen)
                spoiler::dust(*p, L.image, quint32(qHash(id)), 1.0, 0.0, 1.2);
        } else if (isVideo(m)) {
            // The play mark and the length belong to the picture: they come out with it.
            p->save();
            if (hidden)
                p->setOpacity(p->opacity() * reveal);
            const QPointF mid = L.image.center();
            p->setRenderHint(QPainter::Antialiasing);
            p->setPen(Qt::NoPen);
            p->setBrush(QColor(0, 0, 0, 150));
            p->drawEllipse(mid, 26, 26);
            p->setBrush(Qt::white);
            p->drawPolygon(QPolygonF({QPointF(mid.x() - 8, mid.y() - 12), QPointF(mid.x() + 13, mid.y()), QPointF(mid.x() - 8, mid.y() + 12)}));
            const qint64 ms = qint64(m.value("file").toObject().value("duration").toDouble());
            if (ms > 0) {
                p->setFont(Theme::instance()->font(12, QFont::DemiBold));
                const QString length = clockText(ms);
                const QRectF pill(L.image.left() + 10, L.image.top() + 10, QFontMetricsF(p->font()).horizontalAdvance(length) + 16, 22);
                p->setBrush(QColor(0, 0, 0, 150));
                p->drawRoundedRect(pill, 11, 11);
                p->setPen(Qt::white);
                p->drawText(pill, Qt::AlignCenter, length);
            }
            p->restore();
        }
        p->restore();
    }

    if (!L.options.isEmpty()) {
        const QJsonObject poll = m.value("poll").toObject();
        const QJsonArray opts = poll.value("options").toArray();
        const QJsonArray my = poll.value("my_choices").toArray();
        const bool closed = poll.value("closed").toBool(), multiple = poll.value("multiple").toBool();
        const int total = poll.value("voters").toInt();
        const bool results = closed || !my.isEmpty();
        p->setFont(pollFont());
        p->setPen(fg);
        p->drawText(L.text, Qt::TextWordWrap, messageText(m));
        QString info = closed ? QStringLiteral("Опрос завершён") : poll.value("anonymous").toBool() ? QStringLiteral("Анонимный опрос") : QStringLiteral("Открытый опрос");
        if (multiple)
            info += QStringLiteral(" · несколько ответов");
        info += QStringLiteral(" · ") + votesText(total);
        p->setFont(Theme::instance()->font(12.5));
        p->setPen(meta);
        p->drawText(L.pollInfo, Qt::AlignLeft | Qt::AlignVCenter, QFontMetricsF(p->font()).elidedText(info, Qt::ElideRight, L.pollInfo.width()));
        const QColor strong = out ? c.onOutgoing : c.accent;
        for (int i = 0; i < L.options.size() && i < opts.size(); ++i) {
            const QRectF r = L.options[i];
            const QJsonObject o = opts[i].toObject();
            const bool chosen = my.contains(i);
            const int votes = o.value("votes").toInt();
            const qreal textX = r.left() + (results ? 48 : 30);
            p->setFont(Theme::instance()->font(14.5, chosen ? QFont::DemiBold : QFont::Normal));
            p->setPen(fg);
            p->drawText(QRectF(textX, r.top(), r.right() - textX, results ? 26 : r.height()), Qt::AlignLeft | Qt::AlignVCenter,
                        QFontMetricsF(p->font()).elidedText(o.value("text").toString(), Qt::ElideRight, r.right() - textX));
            if (results) {
                const int pct = total ? qRound(100.0 * votes / total) : 0;
                p->setFont(Theme::instance()->font(13, QFont::DemiBold));
                p->setPen(chosen ? strong : meta);
                p->drawText(QRectF(r.left(), r.top(), 44, 26), Qt::AlignLeft | Qt::AlignVCenter, QString::number(pct) + "%");
                const QRectF track(textX, r.bottom() - 10, r.right() - textX, 4);
                QColor tc = meta;
                tc.setAlpha(60);
                p->setPen(Qt::NoPen);
                p->setBrush(tc);
                p->drawRoundedRect(track, 2, 2);
                p->setBrush(strong);
                if (votes > 0)
                    p->drawRoundedRect(QRectF(track.topLeft(), QSizeF(qMax(4.0, track.width() * votes / qMax(total, 1)), 4)), 2, 2);
            } else {
                const QRectF box(r.left() + 2, r.center().y() - 9, 18, 18);
                p->setPen(QPen(meta, 1.6));
                p->setBrush(Qt::NoBrush);
                if (multiple)
                    p->drawRoundedRect(box, 5, 5);
                else
                    p->drawEllipse(box);
            }
        }
    } else if (!L.call.isNull()) {
        const QJsonObject call = m.value("call").toObject();
        const bool missed = !out && call.value("status").toString() == "missed";
        const QRectF dot(L.call.left(), L.call.top(), 38, 38);
        p->setPen(Qt::NoPen);
        p->setBrush(out ? QColor(255, 255, 255, 46) : c.selected);
        p->drawEllipse(dot);
        ui::paintIcon(p, dot.adjusted(10, 10, -10, -10), call.value("video").toBool() ? "video" : "phone", missed ? c.warning : (out ? c.onOutgoing : c.accent));
        p->setFont(Theme::instance()->font(14.5, QFont::DemiBold));
        p->setPen(missed ? c.warning : fg);
        const QRectF tr = L.call.adjusted(48, 0, 0, 0);
        p->drawText(tr, Qt::AlignLeft | Qt::AlignVCenter, QFontMetricsF(p->font()).elidedText(messageText(m), Qt::ElideRight, tr.width()));
    } else if (L.big) {
        const QStringList keys = animatedemoji::keysOf(messageText(m));
        if (!keys.isEmpty()) {
            const qreal side = animatedemoji::drawSize(int(keys.size()));
            const qint64 elapsed = clockMs() - emojiStart(m.value("id").toString());
            qreal x = L.text.left();
            bool moving = false;
            for (const QString &key : keys) {
                const animatedemoji::Sheet sheet = animatedemoji::sheet(key);
                if (sheet.valid())
                    moving |= animatedemoji::paint(p, sheet, QRectF(x, L.text.center().y() - side / 2, side, side), elapsed);
                x += side + 4;
            }
            if (moving)
                keepPainting(opt.widget);
        } else {
            p->setFont(bigEmojiFont(bigEmojiCount(m)));
            p->setPen(fg);
            p->drawText(L.text, Qt::AlignLeft | Qt::AlignVCenter, messageText(m));
        }
    } else if (!L.text.isNull()) {
        QTextDocument *d = textDoc(m);
        QAbstractTextDocumentLayout::PaintContext ctx;
        ctx.palette.setColor(QPalette::Text, fg);
        if (selA != selB && selId == m.value("id").toString()) {
            QAbstractTextDocumentLayout::Selection sel;
            sel.cursor = QTextCursor(d);
            sel.cursor.setPosition(qMin(selA, selB));
            sel.cursor.setPosition(qMax(selA, selB), QTextCursor::KeepAnchor);
            QColor hl = c.accent;
            hl.setAlphaF(0.4);
            sel.format.setBackground(hl);
            sel.format.setForeground(fg);
            ctx.selections << sel;
        }
        p->save();
        p->translate(L.text.topLeft());
        d->documentLayout()->draw(p, ctx);
        p->restore();
        // Hidden runs lie under a block of dust until the reader opens them.
        const QList<QPair<int, int>> &runs = rich(m)->hidden;
        if (!runs.isEmpty() && view) {
            const qreal rv = view->textRevealOf(m.value("id").toString());
            if (rv < 1) {
                const QColor plate = spoiler::plate(out ? c.outgoing : c.raised, Theme::instance()->isDark(), out);
                const quint32 seed = quint32(qHash(m.value("id").toString()));
                for (const QRectF &r : spoiler::rects(d, runs))
                    spoiler::textCover(*p, r.translated(L.text.topLeft()).adjusted(-1.5, 1, 1.5, -1), 6, plate, 1 - rv, rv, seed + quint32(qAbs(int(r.top()))));
            }
        }
    }

    const QJsonArray reacts = m.value("reactions").toArray();
    // Chips pop in together when the reactions set changed just now.
    const qreal rt = it->reactAt >= 0 && Theme::ms(180) > 0 ? qBound(0.0, (clockMs() - it->reactAt) / qreal(Theme::ms(180)), 1.0) : 1.0;
    if (rt < 1 && !L.reacts.isEmpty()) {
        p->save();
        p->setOpacity(rt);
        const qreal e = Theme::surfaceEasing().valueForProgress(rt);
        const qreal s = 0.6 + 0.4 * e;
        p->translate(L.reacts[0].center());
        p->scale(s, s);
        p->translate(-L.reacts[0].center());
    }
    p->setFont(reactFont());
    for (int i = 0; i < L.reacts.size() && i < reacts.size(); ++i) {
        const QJsonObject r = reacts[i].toObject();
        const bool mine = r.value("mine").toBool();
        QColor bg = tinted ? QColor(255, 255, 255, mine ? 80 : 36) : (mine ? c.action : c.muted);
        if (!tinted)
            bg.setAlphaF(mine ? 0.28f : 0.16f);
        p->setPen(mine ? QPen(tinted ? c.onOutgoing : c.accent, 1) : Qt::NoPen);
        p->setBrush(bg);
        p->drawRoundedRect(L.reacts[i].adjusted(0.5, 0.5, -0.5, -0.5), 13, 13);
        p->setPen(fg);
        p->drawText(L.reacts[i], Qt::AlignCenter, r.value("emoji").toString() + " " + QString::number(r.value("count").toInt()));
    }
    if (rt < 1 && !L.reacts.isEmpty())
        p->restore();

    p->setFont(metaFont());
    p->setPen(meta);
    const QString time = QDateTime::fromMSecsSinceEpoch(qint64(m.value("sent_at").toDouble())).toString("HH:mm");
    const QString stamp = (m.value("edited").toBool() ? QStringLiteral("изменено ") : QString()) + time;
    p->drawText(L.meta, Qt::AlignLeft | Qt::AlignVCenter, stamp);
    if (out) {
        const QString st = m.value("status").toString();
        const QRectF ir(L.meta.left() + QFontMetricsF(p->font()).horizontalAdvance(stamp) + 4, L.meta.center().y() - 9, 18, 18);
        if (st == "queued")
            ui::paintIcon(p, ir, "clock", meta, 1.8);
        else if (st == "sent")
            ui::paintIcon(p, ir, "tick", meta, 1.8);
        else if (st == "delivered")
            ui::paintIcon(p, ir, "check", meta, 1.8);
        else if (st == "read")
            ui::paintIcon(p, ir, "check", c.onOutgoing, 2.6);
        else if (st == "failed")
            ui::paintIcon(p, ir, "alert", c.warning, 2.0);
        const int n = m.value("read_count").toInt();
        if (model->group && n > 0) {
            p->setPen(meta);
            p->drawText(QRectF(ir.right() + 3, L.meta.top(), 30, L.meta.height()), Qt::AlignLeft | Qt::AlignVCenter, QString::number(n));
        }
    }
    if (!L.retry.isNull()) {
        p->setFont(Theme::instance()->font(12.5, QFont::DemiBold));
        p->setPen(c.warning);
        p->drawText(L.retry, (out ? Qt::AlignRight : Qt::AlignLeft) | Qt::AlignVCenter, QStringLiteral("Не отправлено · Повторить"));
    }
    if (checking) {
        const QRectF cr(12, L.height / 2 - 11, 22, 22);
        p->setPen(QPen(checked ? c.accent : c.muted, 1.8));
        p->setBrush(checked ? c.accent : Qt::NoBrush);
        p->drawEllipse(cr);
        if (checked)
            ui::paintIcon(p, cr.adjusted(5, 5, -5, -5), "tick", c.onAccent, 2.2);
    }
    // A deleted message dissolves into dust on its way out.
    if (goneT >= 0 && goneT < 1)
        spoiler::dust(*p, L.bubble, quint32(qHash(m.value("id").toString())), (1 - goneT) * 0.85, goneT, 0.6);
    p->restore();
}

// ---- view ----

MessageView::MessageView(QWidget *parent) : QListView(parent)
{
    m_model = new MessageModel(this);
    setModel(m_model);
    m_delegate = new MessageDelegate(this);
    setItemDelegate(m_delegate);
    setFrameShape(QFrame::NoFrame);
    setVerticalScrollMode(QAbstractItemView::ScrollPerPixel);
    setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    setSelectionMode(QAbstractItemView::SingleSelection);
    setMouseTracking(true);
    setResizeMode(QListView::Adjust);
    setAccessibleName(QStringLiteral("Сообщения"));
    viewport()->setAutoFillBackground(false);
    verticalScrollBar()->setSingleStep(28);
    connect(Playback::instance(), &Playback::changed, viewport(), qOverload<>(&QWidget::update));
    connect(Playback::instance(), &Playback::failed, this, &MessageView::toast);
    connect(Transcriber::instance(), &Transcriber::changed, viewport(), qOverload<>(&QWidget::update));
    connect(Transcriber::instance(), &Transcriber::notice, this, &MessageView::toast);
    m_anim.setInterval(16);
    connect(&m_anim, &QTimer::timeout, this, [this] {
        bool running = false;
        const qint64 now = clockMs();
        for (int i = 0; i < m_model->rowCount(); ++i) {
            const auto &it = m_model->item(i);
            if ((it.appearAt >= 0 && now - it.appearAt < kAppearMs) || (it.reactAt >= 0 && now - it.reactAt < 180))
                running = true;
        }
        // A row closing under itself changes the height of the list: lay it out again each frame.
        if (m_model->anyGone()) {
            const bool bottom = atBottom();
            const int distance = verticalScrollBar()->maximum() - verticalScrollBar()->value();
            m_model->finishGone();
            doItemsLayout();
            if (bottom)
                scrollToBottom();
            else
                restoreBottomDistance(distance);
            running = true;
        }
        if (liveCover())
            running = true;
        if (!m_flashId.isEmpty()) {
            if (now - m_flashAt < 1600)
                running = true;
            else
                m_flashId.clear();
        }
        viewport()->update();
        if (!running)
            m_anim.stop();
    });
    m_jump = new ui::IconButton("down", QStringLiteral("В самый низ"), this, 44);
    m_jump->setFloating(true);
    m_jump->hide();
    connect(m_jump, &QAbstractButton::clicked, this, &MessageView::scrollToNewest);
    connect(verticalScrollBar(), &QScrollBar::valueChanged, this, [this](int v) {
        if (v < 300 && !m_loading && m_hasMore && !m_searching && !m_conv.isEmpty())
            load(true);
        if (atBottom()) {
            m_newBelow = 0;
            m_jump->hide();
            emit readable();
        } else if (!m_searching && verticalScrollBar()->maximum() - v > viewport()->height() && !m_jump->isVisible()) {
            // More than a screen of history below: offer the way back down.
            placeJump();
            m_jump->show();
        }
    });
    connect(Theme::instance(), &Theme::changed, viewport(), qOverload<>(&QWidget::update));
    connect(ImageCache::instance(), &ImageCache::changed, viewport(), qOverload<>(&QWidget::update));
    connect(Theme::instance(), &Theme::fontChanged, this, [this] {
        const int d = verticalScrollBar()->maximum() - verticalScrollBar()->value();
        doItemsLayout();
        restoreBottomDistance(d);
    });
}

void MessageView::paintEvent(QPaintEvent *e)
{
    {
        QPainter bg(viewport());
        Theme::paintBackdrop(bg, viewport());
    }
    QListView::paintEvent(e);
    if (m_jump->isVisible() && m_newBelow > 0) {
        QPainter p(viewport());
        p.setRenderHint(QPainter::Antialiasing);
        const QString n = QString::number(m_newBelow);
        const QRectF b(m_jump->geometry().right() - 14, m_jump->geometry().top() - 8, 22, 20);
        p.setPen(Qt::NoPen);
        p.setBrush(Theme::p().action);
        p.drawRoundedRect(b, 8, 8);
        p.setPen(Theme::p().onAccent);
        p.setFont(Theme::instance()->font(11, QFont::Bold));
        p.drawText(b, Qt::AlignCenter, n);
    }
}

bool MessageView::atBottom() const
{
    return verticalScrollBar()->value() >= verticalScrollBar()->maximum() - 40;
}

void MessageView::setConversation(const QString &id, bool group)
{
    exitCheckMode();
    // Leaving a chat is the last chance for a view-once file that was opened here but never burned,
    // and it closes every hidden picture and hidden text of that chat again.
    if (!m_conv.isEmpty() && m_conv != id)
        Core::instance()->call("burn_viewed", {{"conversation_id", m_conv}}, this, [](const QJsonValue &, const CoreError &) {});
    m_reveal.clear();
    m_textReveal.clear();
    m_origin.clear();
    m_openingWave.clear();
    m_revealRequests.clear();
    m_openText.clear();
    m_conv = id;
    m_hasMore = true;
    m_searching = false;
    m_newBelow = 0;
    m_jump->hide();
    m_jumpId.clear();
    m_flashId.clear();
    ++m_generation;
    m_loading = false;
    m_model->clear();
    m_model->group = group;
    m_model->flat = false;
    if (!id.isEmpty())
        load(false);
}

void MessageView::setCopyProtection(bool copy, bool forward)
{
    if (copy == m_copyBlocked && forward == m_forwardBlocked)
        return;
    m_copyBlocked = copy;
    m_forwardBlocked = forward;
    exitCheckMode();
    if (copy)
        clearSelection();
}

void MessageView::closeMediaViewers()
{
    ::closeMediaViewers(window());
}

void MessageView::refresh()
{
    if (m_searching || m_conv.isEmpty())
        return;
    load(false);
}

void MessageView::load(bool older)
{
    if (older && (m_loading || !m_hasMore))
        return;
    m_loading = true;
    const int gen = m_generation;
    QJsonObject params{{"conversation_id", m_conv}};
    if (older) {
        params["before"] = double(m_model->oldestLocalId());
        params["limit"] = 50;
    } else {
        params["limit"] = qBound(50, m_model->messageCount() + 20, 200);
    }
    Core::instance()->call("list_messages", params, this, [this, gen, older](const QJsonValue &v, const CoreError &e) {
        if (gen != m_generation)
            return;
        m_loading = false;
        if (!e.ok())
            return emit toast(e.message);
        QList<QJsonObject> page;
        for (const auto &x : v.toArray())
            page << x.toObject();
        if (older && page.size() < 50)
            m_hasMore = false;
        applyPage(page, older);
        if (!m_jumpId.isEmpty()) {
            const QString id = m_jumpId;
            m_jumpId.clear();
            jumpToMessage(id);
        }
    });
}

void MessageView::jumpToMessage(const QString &id)
{
    if (m_searching || id.isEmpty())
        return;
    for (int i = 0; i < m_model->rowCount(); ++i) {
        const MessageItem &it = m_model->item(i);
        if (!it.isDate && it.msg.value("id").toString() == id) {
            m_jumpId.clear();
            scrollTo(m_model->index(i, 0), QAbstractItemView::PositionAtCenter);
            m_flashId = id;
            m_flashAt = clockMs();
            m_anim.start();
            viewport()->update();
            return;
        }
    }
    if (!m_hasMore) {
        emit toast(QStringLiteral("Сообщение не найдено в истории"));
        return;
    }
    m_jumpId = id;
    load(true);
}

qreal MessageView::flashOf(const QString &id) const
{
    if (m_flashId.isEmpty() || m_flashId != id)
        return 0;
    const qreal t = (clockMs() - m_flashAt) / 1600.0;
    return t >= 1 ? 0 : (t < 0.15 ? t / 0.15 : 1 - (t - 0.15) / 0.85);
}

qreal MessageView::revealOf(const QString &id, bool closed) const
{
    auto it = m_reveal.constFind(id);
    if (it == m_reveal.constEnd())
        return closed ? 0 : 1;
    return it->value(Theme::ms(int(kRevealMs)));
}

qreal MessageView::textRevealOf(const QString &id) const
{
    auto it = m_textReveal.constFind(id);
    if (it == m_textReveal.constEnd())
        return m_openText.contains(id) ? 1 : 0;
    return it->value(Theme::ms(int(kRevealMs)));
}

QPointF MessageView::revealOrigin(const QString &id) const
{
    return m_origin.value(id, QPointF(0.5, 0.5));
}

bool MessageView::revealOpening(const QString &id) const
{
    return m_openingWave.value(id, true);
}

void MessageView::setRevealOrigin(const QString &id, const QPointF &origin)
{
    const auto it = m_reveal.constFind(id);
    if (it != m_reveal.constEnd() && it->moving(Theme::ms(int(kRevealMs))))
        return; // Reverse the current mask without a spatial jump.
    m_origin.insert(id, QPointF(qBound(0.0, origin.x(), 1.0), qBound(0.0, origin.y(), 1.0)));
}

bool MessageView::isMediaRevealed(const QJsonObject &m) const
{
    const auto it = m_reveal.constFind(m.value("id").toString());
    return it == m_reveal.constEnd() ? !isSpoiler(m) : it->to > 0.5;
}

void MessageView::revealHidden(const QJsonObject &m)
{
    if (isOnce(m) || isTimed(m) || isMediaRevealed(m))
        return;
    const QString id = m.value("id").toString();
    const int ms = Theme::ms(int(kRevealMs));
    m_openingWave[id] = true;
    m_reveal[id].start(1, ms);
    const int request = ++m_revealRequests[id];
    const int generation = m_generation;
    const QString conversation = m_conv;
    m_anim.start();
    viewport()->update();
    Core::instance()->call("media_shown", {{"message_id", id}, {"on", true}}, this, [this, id, ms, request, generation, conversation](const QJsonValue &, const CoreError &e) {
        // A reveal write completing after the chat was left must not undo burn_viewed.
        if (generation != m_generation) {
            if (e.ok() && !conversation.isEmpty())
                Core::instance()->call("burn_viewed", {{"conversation_id", conversation}});
            return;
        }
        if (e.ok() || m_revealRequests.value(id) != request)
            return;
        emit toast(e.message);
        m_reveal[id].start(0, ms);
        m_anim.start();
        viewport()->update();
    });
}

void MessageView::toggleText(const QJsonObject &m)
{
    const QString id = m.value("id").toString();
    const bool open = m_openText.contains(id);
    if (open)
        m_openText.remove(id);
    else
        m_openText.insert(id);
    m_textReveal[id].start(open ? 0 : 1, Theme::ms(int(kRevealMs)));
    m_anim.start();
    viewport()->update();
}

bool MessageView::liveCover() const
{
    if (Theme::ms(int(kRevealMs)) == 0)
        return false; // reduced motion: the dust stands still and covers jump
    const auto *m = qobject_cast<const MessageModel *>(model());
    if (!m)
        return false;
    const int ms = Theme::ms(int(kRevealMs));
    for (int i = 0; i < m->rowCount(); ++i) {
        const MessageItem &it = m->item(i);
        if (it.isDate)
            continue;
        const QJsonObject &m = it.msg;
        const QString id = m.value("id").toString();
        if ((isOnce(m) || isTimed(m)) && !isViewed(m))
            return true; // the dust on a view-once cover drifts until it is opened
        if (isHiddenMedia(m)) {
            if (isSpoiler(m))
                return true;
            auto r = m_reveal.constFind(id);
            if (r != m_reveal.constEnd() && r->moving(ms))
                return true;
        }
        if (hasHiddenText(m)) {
            if (!m_openText.contains(id))
                return true;
            auto r = m_textReveal.constFind(id);
            if (r != m_textReveal.constEnd() && r->moving(ms))
                return true;
        }
    }
    return false;
}

bool MessageView::spoilerTextAt(const QJsonObject &m, const MessageLayout &L, const QPoint &pos) const
{
    if (L.text.isNull() || !L.text.contains(pos))
        return false;
    const QList<QPair<int, int>> &runs = rich(m)->hidden;
    if (runs.isEmpty())
        return false;
    const QPointF local = QPointF(pos) - L.text.topLeft();
    for (const QRectF &r : spoiler::rects(textDoc(m), runs))
        if (r.adjusted(-2, 0, 2, 0).contains(local))
            return true;
    return false;
}

void MessageView::applyPage(const QList<QJsonObject> &page, bool older)
{
    const bool first = m_model->messageCount() == 0;
    const bool wasBottom = first || atBottom();
    const int distance = verticalScrollBar()->maximum() - verticalScrollBar()->value();
    const QStringList appended = m_model->merge(page, !older && !first, older);
    doItemsLayout();
    if (wasBottom && !older) {
        scrollToBottom();
    } else {
        restoreBottomDistance(distance);
        int incoming = 0;
        for (const auto &m : page)
            if (appended.contains(m.value("id").toString()) && !m.value("outgoing").toBool())
                ++incoming;
        // Our own message always brings the view down; incoming ones never move it.
        bool own = false;
        for (const auto &m : page)
            if (appended.contains(m.value("id").toString()) && m.value("outgoing").toBool())
                own = true;
        if (own) {
            scrollToBottom();
        } else if (incoming > 0) {
            m_newBelow += incoming;
            placeJump();
            m_jump->show();
            viewport()->update();
        }
    }
    bool fresh = !appended.isEmpty() && !older && !first;
    if (!fresh)
        for (int i = 0; i < m_model->rowCount(); ++i)
            if (const auto &it = m_model->item(i); it.reactAt >= 0 && clockMs() - it.reactAt < 2000) {
                fresh = true;
                break;
            }
    if (fresh || m_model->anyGone() || liveCover())
        m_anim.start();
    if (atBottom())
        emit readable();
}

void MessageView::restoreBottomDistance(int distance)
{
    verticalScrollBar()->setValue(verticalScrollBar()->maximum() - distance);
}

void MessageView::scrollToNewest()
{
    if (m_searching)
        return;
    scrollToBottom();
    m_newBelow = 0;
    m_jump->hide();
}

void MessageView::showSearch(const QString &query)
{
    ++m_generation;
    if (query.trimmed().isEmpty()) {
        if (m_searching) {
            m_searching = false;
            m_model->clear();
            m_model->flat = false;
            load(false);
        }
        return;
    }
    m_searching = true;
    const int gen = m_generation;
    Core::instance()->call("search_messages", {{"conversation_id", m_conv}, {"query", query}}, this, [this, gen](const QJsonValue &v, const CoreError &e) {
        if (gen != m_generation)
            return;
        if (!e.ok())
            return emit toast(e.message);
        QList<QJsonObject> list;
        for (const auto &x : v.toArray())
            list << x.toObject();
        m_model->flat = true;
        m_model->setFlat(list);
        doItemsLayout();
        scrollToBottom();
    });
}

void MessageView::resizeEvent(QResizeEvent *e)
{
    const int d = verticalScrollBar()->maximum() - verticalScrollBar()->value();
    QListView::resizeEvent(e);
    doItemsLayout();
    restoreBottomDistance(d);
    placeJump();
    placeCheckBar();
}

void MessageView::placeJump()
{
    m_jump->move(viewport()->width() - 64, viewport()->height() - 60);
    m_jump->raise();
}

void MessageView::placeCheckBar()
{
    if (!m_checkBar)
        return;
    m_checkBar->adjustSize();
    m_checkBar->move((viewport()->width() - m_checkBar->width()) / 2, 10);
    m_checkBar->raise();
}

// Checked messages in chat order for bulk actions.
static QList<QJsonObject> checkedMessages(const MessageModel *model, const QSet<QString> &ids)
{
    QList<QJsonObject> out;
    for (int i = 0; i < model->rowCount(); ++i) {
        const MessageItem &it = model->item(i);
        if (!it.isDate && ids.contains(it.msg.value("id").toString()))
            out << it.msg;
    }
    return out;
}

void MessageView::enterCheckMode(const QString &id)
{
    if (id.isEmpty())
        return;
    if (!m_checkMode) {
        m_checkMode = true;
        clearSelection();
        auto *bar = new CheckBar(this);
        auto *l = new QHBoxLayout(bar);
        l->setContentsMargins(18, 4, 8, 4);
        l->setSpacing(8);
        m_checkCount = new QLabel(bar);
        l->addWidget(m_checkCount);
        auto *fwd = new ui::Button(QStringLiteral("Переслать"), ui::Button::Flat, bar);
        auto *copy = new ui::Button(QStringLiteral("Копировать"), ui::Button::Flat, bar);
        fwd->setVisible(!m_forwardBlocked);
        copy->setVisible(!m_copyBlocked);
        auto *del = new ui::Button(QStringLiteral("Удалить…"), ui::Button::Danger, bar);
        auto *x = new ui::IconButton("close", QStringLiteral("Отмена"), bar, 32);
        l->addWidget(fwd);
        l->addWidget(copy);
        l->addWidget(del);
        l->addWidget(x);
        connect(fwd, &QAbstractButton::clicked, bar, [this] {
            if (m_forwardBlocked)
                return;
            const QList<QJsonObject> sel = checkedMessages(m_model, m_checked);
            QJsonArray arr;
            for (const auto &m : sel)
                if (const QString k = m.value("kind").toString(); (k == "text" || k == "file" || k == "poll") && m.value("status").toString() != "failed")
                    arr << m;
            exitCheckMode();
            if (!arr.isEmpty())
                emit forwardRequested(arr);
        });
        connect(copy, &QAbstractButton::clicked, bar, [this] {
            if (m_copyBlocked)
                return;
            QStringList text;
            for (const auto &m : checkedMessages(m_model, m_checked)) {
                const QString t = messageText(m);
                if (!t.isEmpty())
                    text << t;
            }
            if (!text.isEmpty())
                QApplication::clipboard()->setText(text.join('\n'));
            exitCheckMode();
        });
        connect(del, &QAbstractButton::clicked, bar, [this, del] {
            auto *menu = new PopupMenu(this);
            bool allMine = true;
            for (const auto &m : checkedMessages(m_model, m_checked))
                allMine = allMine && m.value("outgoing").toBool();
            menu->addAction(QStringLiteral("Удалить у себя"), this, [this] {
                const QList<QJsonObject> sel = checkedMessages(m_model, m_checked);
                exitCheckMode();
                for (const auto &m : sel)
                    Core::instance()->call("delete_local_message", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
                        if (!e.ok())
                            emit toast(e.message);
                    });
            });
            QAction *all = menu->addAction(QStringLiteral("Удалить у всех"), this, [this] {
                const QList<QJsonObject> sel = checkedMessages(m_model, m_checked);
                exitCheckMode();
                for (const auto &m : sel)
                    Core::instance()->call("delete_everywhere", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
                        if (!e.ok())
                            emit toast(e.message);
                    });
            });
            all->setEnabled(allMine);
            menu->popup(del->mapToGlobal(del->rect().bottomLeft()));
        });
        connect(x, &QAbstractButton::clicked, bar, [this] { exitCheckMode(); });
        m_checkBar = bar;
        m_checkBar->show();
        placeCheckBar();
    }
    toggleCheck(id);
}

void MessageView::exitCheckMode()
{
    if (!m_checkMode)
        return;
    m_checkMode = false;
    m_checked.clear();
    if (m_checkBar) {
        m_checkBar->deleteLater();
        m_checkBar = nullptr;
        m_checkCount = nullptr;
    }
    viewport()->update();
}

void MessageView::toggleCheck(const QString &id)
{
    if (!m_checked.remove(id))
        m_checked.insert(id);
    if (m_checked.isEmpty())
        return exitCheckMode();
    if (m_checkCount)
        m_checkCount->setText(QStringLiteral("Выбрано: %1").arg(m_checked.size()));
    viewport()->update();
}

QJsonObject MessageView::messageAt(const QPoint &pos, MessageLayout *lay) const
{
    const QModelIndex idx = indexAt(pos);
    if (!idx.isValid())
        return {};
    const MessageItem &it = m_model->item(idx.row());
    if (it.isDate || it.msg.value("kind") == "service")
        return {};
    const QRect vr = visualRect(idx);
    MessageLayout L = MessageDelegate::layout(it, vr.width(), m_model->group && !m_model->flat);
    L.bubble.translate(vr.topLeft());
    L.download.translate(vr.topLeft());
    L.retry.translate(vr.topLeft());
    L.text.translate(vr.topLeft());
    L.image.translate(vr.topLeft());
    for (QRectF *r : {&L.voice, &L.play, &L.wave, &L.speed, &L.duration, &L.circle, &L.transBtn, &L.transcript})
        r->translate(vr.topLeft());
    for (QRectF &o : L.options)
        o.translate(vr.topLeft());
    for (QRectF &r : L.reacts)
        r.translate(vr.topLeft());
    if (lay)
        *lay = L;
    return it.msg;
}

int MessageView::textHit(const QPoint &pos) const
{
    if (!m_selIndex.isValid())
        return 0;
    const MessageItem &it = m_model->item(m_selIndex.row());
    const QRect vr = visualRect(m_selIndex);
    MessageLayout L = MessageDelegate::layout(it, vr.width(), m_model->group && !m_model->flat);
    L.text.translate(vr.topLeft());
    QTextDocument *d = textDoc(it.msg);
    const QPointF local = QPointF(pos) - L.text.topLeft();
    if (local.y() < 0)
        return 0;
    if (local.y() > L.text.height())
        return d->characterCount() - 1;
    return qMax(0, d->documentLayout()->hitTest(local, Qt::FuzzyHit));
}

QString MessageView::selectedText() const
{
    if (m_delegate->selA == m_delegate->selB || !m_selIndex.isValid())
        return {};
    return mathtext::plainText(textDoc(m_model->item(m_selIndex.row()).msg), qMin(m_delegate->selA, m_delegate->selB),
                               qMax(m_delegate->selA, m_delegate->selB));
}

void MessageView::clearSelection()
{
    if (m_delegate->selA == m_delegate->selB)
        return;
    m_delegate->selA = m_delegate->selB = 0;
    viewport()->update();
}

void MessageView::mousePressEvent(QMouseEvent *e)
{
    if (m_checkMode) {
        if (e->button() == Qt::LeftButton) {
            const QJsonObject m = messageAt(e->pos());
            if (!m.isEmpty())
                toggleCheck(m.value("id").toString());
        }
        return;
    }
    clearSelection();
    if (e->button() == Qt::LeftButton) {
        MessageLayout L;
        const QJsonObject m = messageAt(e->pos(), &L);
        if (!m.isEmpty() && !L.big && L.options.isEmpty() && !L.text.isNull() && L.text.contains(e->pos()) && linkAt(m, L, e->pos()).isEmpty() &&
            !spoilerTextAt(m, L, e->pos())) {
            m_selIndex = QPersistentModelIndex(indexAt(e->pos()));
            m_selPress = e->pos();
            m_selDragging = true;
            m_selMoved = false;
            m_delegate->selId = m.value("id").toString();
            m_delegate->selA = m_delegate->selB = textHit(e->pos());
        }
    }
    QListView::mousePressEvent(e);
}

void MessageView::mouseMoveEvent(QMouseEvent *e)
{
    if (m_selDragging && (e->buttons() & Qt::LeftButton)) {
        if ((e->pos() - m_selPress).manhattanLength() > 4)
            m_selMoved = true;
        if (m_selMoved) {
            m_delegate->selB = textHit(e->pos());
            viewport()->setCursor(Qt::IBeamCursor);
            viewport()->update();
            return;
        }
    }
    MessageLayout L;
    const QJsonObject m = messageAt(e->pos(), &L);
    bool hand = !m.isEmpty() && (L.download.contains(e->pos()) || L.retry.contains(e->pos()) || L.image.contains(e->pos()) || L.play.contains(e->pos()) ||
                                 L.wave.contains(e->pos()) || L.circle.contains(e->pos()) || L.transBtn.contains(e->pos()) ||
                                 L.bubble.contains(e->pos()) || L.avatar.contains(e->pos()) || L.name.contains(e->pos()) || !linkAt(m, L, e->pos()).isEmpty());
    if (!m.isEmpty() && !m.value("poll").toObject().value("closed").toBool())
        for (const QRectF &o : L.options)
            hand = hand || o.contains(e->pos());
    viewport()->setCursor(hand ? Qt::PointingHandCursor : Qt::ArrowCursor);
    QListView::mouseMoveEvent(e);
}

void MessageView::mouseReleaseEvent(QMouseEvent *e)
{
    if (m_checkMode)
        return;
    if (m_selDragging) {
        m_selDragging = false;
        // A drag selected text: keep it for Ctrl+C instead of opening the menu.
        if (m_selMoved && m_delegate->selA != m_delegate->selB) {
            m_selMoved = false;
            QListView::mouseReleaseEvent(e);
            return;
        }
        m_selMoved = false;
        clearSelection();
    }
    MessageLayout L;
    const QJsonObject m = messageAt(e->pos(), &L);
    if (e->button() == Qt::LeftButton && !m.isEmpty()) {
        const QString link = linkAt(m, L, e->pos());
        const QJsonArray reacts = m.value("reactions").toArray();
        int option = -1, chip = -1;
        for (int i = 0; i < L.options.size(); ++i)
            if (L.options[i].contains(e->pos()))
                option = i;
        for (int i = 0; i < L.reacts.size(); ++i)
            if (L.reacts[i].contains(e->pos()))
                chip = i;
        if (L.avatar.contains(e->pos()) || L.name.contains(e->pos()))
            emit profileRequested(m.value("sender_user_id").toString());
        else if (L.download.contains(e->pos()))
            openFile(m);
        else if (L.retry.contains(e->pos()))
            retry(m);
        else if (L.image.contains(e->pos())) {
            // Reveal only on the first tap; an already revealed picture opens in the viewer.
            if (isViewed(m))
                emit toast(m.value("file").toObject().value("shot").toBool() ? QStringLiteral("Скриншот сделан · Просмотрено") : QStringLiteral("Просмотрено"));
            else if (isHiddenMedia(m) && !isOnce(m) && !isTimed(m) && !isMediaRevealed(m)) {
                setRevealOrigin(m.value("id").toString(),
                                QPointF((e->pos().x() - L.image.left()) / qMax(1.0, L.image.width()),
                                        (e->pos().y() - L.image.top()) / qMax(1.0, L.image.height())));
                revealHidden(m);
            } else if (isVideo(m))
                openFile(m);
            else
                openImage(m);
        }
        else if (L.play.contains(e->pos()) || L.circle.contains(e->pos()))
            Playback::instance()->toggle(m);
        else if (L.wave.contains(e->pos())) {
            // A click on the wave jumps there; on a message that is not playing it starts it first.
            const QString id = m.value("id").toString();
            if (Playback::instance()->state(id) == Playback::State::Idle)
                Playback::instance()->toggle(m);
            else
                Playback::instance()->seek(id, (e->pos().x() - L.wave.left()) / L.wave.width());
        } else if (L.speed.contains(e->pos()) && Playback::instance()->state(m.value("id").toString()) != Playback::State::Idle)
            Playback::instance()->cycleSpeed();
        else if (L.transBtn.contains(e->pos()))
            Transcriber::instance()->request(m, this);
        else if (spoilerTextAt(m, L, e->pos()))
            toggleText(m);
        else if (link.startsWith(QStringLiteral("mention:")))
            openMention(link.mid(8));
        else if (!link.isEmpty()) {
            const QUrl u(link);
            if (u.scheme().compare(QLatin1String("http"), Qt::CaseInsensitive) == 0 ||
                u.scheme().compare(QLatin1String("https"), Qt::CaseInsensitive) == 0)
                QDesktopServices::openUrl(u);
        }
        else if (option >= 0)
            vote(m, option);
        else if (chip >= 0 && chip < reacts.size())
            react(m, reacts[chip].toObject().value("emoji").toString());

    }
    QListView::mouseReleaseEvent(e);
}

void MessageView::mouseDoubleClickEvent(QMouseEvent *e)
{
    if (m_checkMode || e->button() != Qt::LeftButton)
        return;
    MessageLayout L;
    const QJsonObject m = messageAt(e->pos(), &L);
    if (m.isEmpty())
        return;
    // Buttons, links, photos and poll answers keep their own clicks.
    bool control = L.download.contains(e->pos()) || L.retry.contains(e->pos()) || L.image.contains(e->pos()) || L.play.contains(e->pos()) ||
                   L.wave.contains(e->pos()) || L.circle.contains(e->pos()) || L.speed.contains(e->pos()) || L.transBtn.contains(e->pos()) || !linkAt(m, L, e->pos()).isEmpty() ||
                   spoilerTextAt(m, L, e->pos());
    for (const QRectF &r : L.options)
        control = control || r.contains(e->pos());
    for (const QRectF &r : L.reacts)
        control = control || r.contains(e->pos());
    const QString kind = m.value("kind").toString();
    if (control || !m_canReact || m_searching || !(kind == "text" || kind == "file" || kind == "poll") || m.value("status").toString() == "failed")
        return;
    clearSelection();
    react(m, quickReaction());
}

QString MessageView::linkAt(const QJsonObject &m, const MessageLayout &L, const QPoint &pos) const
{
    if (L.text.isNull() || !L.options.isEmpty() || !L.text.contains(pos))
        return {};
    const QString href = textDoc(m)->documentLayout()->anchorAt(pos - L.text.topLeft());
    if (href.startsWith(QStringLiteral("mention:")))
        return href;
    return href.startsWith("https://") || href.startsWith("http://") ? href : QString();
}

void MessageView::openMention(const QString &name)
{
    Core::instance()->call("lookup_user", {{"username", name}, {"conversation_id", m_conv}}, this, [this](const QJsonValue &v, const CoreError &e) {
        if (!e.ok())
            emit toast(e.message);
        else
            emit profileRequested(v.toObject().value("user_id").toString());
    });
}

bool MessageView::viewportEvent(QEvent *e)
{
    if (e->type() == QEvent::ToolTip) {
        auto *he = static_cast<QHelpEvent *>(e);
        MessageLayout L;
        const QJsonObject m = messageAt(he->pos(), &L);
        const QJsonArray opts = m.value("poll").toObject().value("options").toArray();
        for (int i = 0; i < L.options.size() && i < opts.size(); ++i) {
            if (!L.options[i].contains(he->pos()))
                continue;
            QStringList who;
            for (const auto &v : opts[i].toObject().value("voters").toArray())
                who << v.toString();
            if (!who.isEmpty()) {
                chrome::showTip(he->globalPos(), who.join(", "), viewport());
                return true;
            }
        }
        const QString link = linkAt(m, L, he->pos());
        if (!link.isEmpty()) {
            chrome::showTip(he->globalPos(), link, viewport());
            return true;
        }
        chrome::hideTip();
        return true;
    }
    return QListView::viewportEvent(e);
}

void MessageView::vote(const QJsonObject &m, int option)
{
    const QJsonObject poll = m.value("poll").toObject();
    if (poll.value("closed").toBool())
        return;
    QJsonArray choices;
    if (poll.value("multiple").toBool()) {
        // Multiple choice: a click toggles the answer.
        const QJsonArray my = poll.value("my_choices").toArray();
        for (const auto &v : my)
            if (v.toInt() != option)
                choices << v;
        if (!my.contains(option))
            choices << option;
    } else {
        choices << option;
    }
    Core::instance()->call("vote_poll", {{"message_id", m.value("id")}, {"choices", choices}}, this, [this](const QJsonValue &, const CoreError &e) {
        if (!e.ok())
            emit toast(e.message);
    });
}

void MessageView::openImage(const QJsonObject &m)
{
    if (isViewed(m))
        return emit toast(QStringLiteral("Просмотрено"));
    // The menu's way in: a hidden picture is opened here first and then shown full window.
    if (!isOnce(m) && !isTimed(m) && isHiddenMedia(m) && !isMediaRevealed(m))
        revealHidden(m);
    const QString id = m.value("id").toString();
    const int generation = m_generation;
    Core::instance()->call("download_file", {{"message_id", id}}, this, [this, m, id, generation](const QJsonValue &v, const CoreError &e) {
        if (generation != m_generation || !isVisible())
            return;
        if (!e.ok())
            return emit toast(e.message);
        const QImage img = viewerImage(v.toObject().value("path").toString());
        if (img.isNull())
            return emit toast(QStringLiteral("Не удалось открыть фото"));
        // A view-once picture is shown outside the chat, in a window Windows keeps out of capture.
        if (isTimed(m)) {
            secureViewer(this, m, this)->setPhoto(img);
            return;
        }
        if (isOnce(m)) {
            showViewOncePhoto(this, img, id, this);
            return;
        }
        new PhotoViewer(window(), img, [this, m, img](PopupMenu *menu) { viewerActions(menu, m, img); });
    });
}

// The menu of an open picture: the actions of its message, the album it came from and the way
// back to it. The viewer stays open — a right click is not a way out.
void MessageView::viewerActions(PopupMenu *menu, const QJsonObject &m, const QImage &img)
{
    std::function<void()> copy, forward, save;
    if (!m_copyBlocked) {
        copy = [this, img] { if (!m_copyBlocked) QApplication::clipboard()->setImage(img); };
        save = [this, m] { saveFile(m); };
    }
    if (!m_forwardBlocked)
        forward = [this, m] { if (!m_forwardBlocked) emit forwardRequested(QJsonArray{m}); };
    viewerMenu(menu, m, this, [this, m] { jumpToMessage(m.value("id").toString()); }, copy, forward, save,
               [this, m] { emit photosRequested(m, conversationPhotos()); });
}

// The photo messages loaded so far, oldest first: the album the open picture came from.
// A picture still under its cover never joins it.
QJsonArray MessageView::conversationPhotos() const
{
    QJsonArray photos;
    for (int i = 0; i < m_model->rowCount(); ++i) {
        const MessageItem &it = m_model->item(i);
        if (!it.isDate && isImage(it.msg) && !isOnce(it.msg) && !isTimed(it.msg) && !(isHiddenMedia(it.msg) && !isMediaRevealed(it.msg)))
            photos.append(it.msg);
    }
    return photos;
}

void MessageView::keyPressEvent(QKeyEvent *e)
{
    if (m_copyBlocked && e->matches(QKeySequence::Copy)) {
        e->accept();
        return;
    }
    if (m_checkMode) {
        if (e->key() == Qt::Key_Escape) {
            exitCheckMode();
            return;
        }
        if (e->matches(QKeySequence::Copy)) {
            QStringList text;
            for (const auto &m : checkedMessages(m_model, m_checked)) {
                const QString t = messageText(m);
                if (!t.isEmpty())
                    text << t;
            }
            if (!text.isEmpty())
                QApplication::clipboard()->setText(text.join('\n'));
            return;
        }
    }
    const QModelIndex idx = currentIndex();
    if (idx.isValid() && !m_model->item(idx.row()).isDate && m_model->item(idx.row()).msg.value("kind") != "service") {
        const QJsonObject m = m_model->item(idx.row()).msg;
        if (e->matches(QKeySequence::Copy)) {
            const QString sel = selectedText();
            QApplication::clipboard()->setText(sel.isEmpty() ? messageText(m) : sel);
            return;
        }
        if ((e->key() == Qt::Key_Return || e->key() == Qt::Key_Enter || e->key() == Qt::Key_Space) && (isVoice(m) || isCircle(m))) {
            Playback::instance()->toggle(m);
            return;
        }
        if ((e->key() == Qt::Key_Return || e->key() == Qt::Key_Enter) && m.value("kind").toString() == "file") {
            if (isHiddenMedia(m) && !isOnce(m) && !isTimed(m) && !isMediaRevealed(m)) {
                setRevealOrigin(m.value("id").toString(), QPointF(0.5, 0.5));
                revealHidden(m);
            } else {
                isImage(m) ? openImage(m) : openFile(m);
            }
            return;
        }
    }
    QListView::keyPressEvent(e);
}

void MessageView::contextMenuEvent(QContextMenuEvent *e)
{
    if (m_checkMode)
        return;
    const QPoint pos = e->reason() == QContextMenuEvent::Mouse ? e->pos() : visualRect(currentIndex()).center();
    const QJsonObject m = messageAt(pos);
    if (m.isEmpty())
        return;
    setCurrentIndex(indexAt(pos));
    showMenu(m, viewport()->mapToGlobal(pos) + QPoint(0, 4));
}

void MessageView::react(const QJsonObject &m, const QString &emoji)
{
    QString mine;
    for (const auto &v : m.value("reactions").toArray())
        if (v.toObject().value("mine").toBool())
            mine = v.toObject().value("emoji").toString();
    // One reaction per person: the same emoji again removes it.
    Core::instance()->call("react", {{"message_id", m.value("id")}, {"emoji", emoji == mine ? QString() : emoji}}, this,
                           [this](const QJsonValue &, const CoreError &e) {
                               if (!e.ok())
                                   emit toast(e.message);
                           });
}

void MessageView::showMenu(const QJsonObject &m, const QPoint &globalPos)
{
    auto *menu = new PopupMenu(this);
    const QString kind = m.value("kind").toString();
    const bool reactable = m_canReact && !m_searching && (kind == "text" || kind == "file" || kind == "poll") && m.value("status").toString() != "failed";
    if (reactable) {
        QString mine;
        for (const auto &v : m.value("reactions").toArray())
            if (v.toObject().value("mine").toBool())
                mine = v.toObject().value("emoji").toString();
        auto *row = new QWidget(menu);
        auto *rl = new QHBoxLayout(row);
        rl->setContentsMargins(8, 4, 8, 4);
        rl->setSpacing(2);
        QFont ef(QStringLiteral("Segoe UI Emoji"));
        ef.setPixelSize(22);
        for (const QString &e : emoji::quick()) {
            auto *b = new QToolButton(row);
            b->setText(e);
            b->setFont(ef);
            b->setAutoRaise(true);
            b->setFixedSize(40, 40);
            b->setCursor(Qt::PointingHandCursor);
            b->setCheckable(true);
            b->setChecked(e == mine);
            b->setAccessibleName(e == mine ? QStringLiteral("Убрать реакцию ") + e : QStringLiteral("Реакция ") + e);
            connect(b, &QToolButton::clicked, menu, [this, menu, m, e] {
                menu->dismiss();
                react(m, e);
            });
            rl->addWidget(b);
        }
        auto *more = new QToolButton(row);
        more->setText(QStringLiteral("+"));
        more->setAutoRaise(true);
        more->setFixedSize(40, 40);
        more->setFont(Theme::instance()->font(20, QFont::DemiBold));
        more->setCursor(Qt::PointingHandCursor);
        more->setAccessibleName(QStringLiteral("Все эмодзи"));
        connect(more, &QToolButton::clicked, menu, [this, menu, m, globalPos] {
            menu->dismiss();
            auto *popup = new EmojiPopup(this, [this, m](const QString &e) { react(m, e); });
            popup->popup(globalPos + QPoint(196, 408));
        });
        rl->addWidget(more);
        menu->addWidget(row);
        menu->addSeparator();
    }
    if (kind != "undecryptable" && kind != "call" && !m_searching)
        menu->addAction(QStringLiteral("Ответить"), this, [this, m] { emit replyRequested(m); });
    if (m.value("outgoing").toBool() && (kind == "text" || kind == "file") && !m_searching &&
        QStringList{"sent", "delivered", "read"}.contains(m.value("status").toString()))
        menu->addAction(QStringLiteral("Изменить"), this, [this, m] { emit editRequested(m); });
    if (!m_copyBlocked && !messageText(m).isEmpty())
        menu->addAction(QStringLiteral("Копировать текст"), this, [this, m] {
            if (!m_copyBlocked)
                QApplication::clipboard()->setText(messageText(m));
        });
    if (isImage(m))
        menu->addAction(QStringLiteral("Открыть фото"), this, [this, m] { openImage(m); });
    if (isVideo(m))
        menu->addAction(QStringLiteral("Открыть видео"), this, [this, m] { openFile(m); });
    if (kind == "poll" && m.value("outgoing").toBool() && !m.value("poll").toObject().value("closed").toBool())
        menu->addAction(QStringLiteral("Завершить опрос"), this, [this, m] {
            Core::instance()->call("close_poll", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
                if (!e.ok())
                    emit toast(e.message);
            });
        });
    if (m_canPin && (kind == "text" || kind == "file" || kind == "poll") && m.value("status").toString() != "failed") {
        const bool pinned = m.value("pinned").toBool();
        menu->addAction(pinned ? QStringLiteral("Открепить") : QStringLiteral("Закрепить"), this, [this, m, pinned] {
            Core::instance()->call("pin_message", {{"message_id", m.value("id")}, {"on", !pinned}}, this, [this](const QJsonValue &, const CoreError &e) {
                if (!e.ok())
                    emit toast(e.message);
            });
        });
    }
    if (!m_copyBlocked && !m_forwardBlocked && (kind == "text" || kind == "file" || kind == "poll") && m.value("status").toString() != "failed" && !isOnce(m) && !isTimed(m))
        menu->addAction(QStringLiteral("В избранное"), this, [this, m] {
            Core::instance()->call("save_message", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
                emit toast(e.ok() ? QStringLiteral("Добавлено в избранное") : e.message);
            });
        });
    if (isVoice(m) || isCircle(m)) {
        bool has = false;
        transcriptOf(m, &has);
        if (has)
            menu->addAction(QStringLiteral("Убрать расшифровку"), this, [m] { Transcriber::instance()->clear(m.value("id").toString()); });
        else
            menu->addAction(QStringLiteral("Расшифровать"), this, [this, m] { Transcriber::instance()->request(m, this); });
    }
    // A view-once file is never handed to another app and never kept; the core refuses it too.
    if (!m_copyBlocked && kind == "file" && !isOnce(m) && !isTimed(m)) {
        menu->addAction(QStringLiteral("Открыть файл"), this, [this, m] { openFile(m); });
        menu->addAction(QStringLiteral("Сохранить как…"), this, [this, m] { saveFile(m); });
    }
    if (m.value("status").toString() == "failed")
        menu->addAction(QStringLiteral("Повторить отправку"), this, [this, m] { retry(m); });
    if (!m_forwardBlocked && (kind == "text" || kind == "file" || kind == "poll") && m.value("status").toString() != "failed" && !isOnce(m) && !isTimed(m))
        menu->addAction(QStringLiteral("Переслать"), this, [this, m] {
            if (!m_forwardBlocked)
                emit forwardRequested(QJsonArray{m});
        });
    menu->addAction(QStringLiteral("Выбрать"), this, [this, m] { enterCheckMode(m.value("id").toString()); });
    menu->addSeparator();
    // A call entry is a local log line: there is nothing to delete at the peer.
    if (m.value("outgoing").toBool() && m.value("status").toString() != "failed" && kind != "call")
        menu->addAction(QStringLiteral("Удалить у всех"), this, [this, m] {
            Core::instance()->call("delete_everywhere", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
                if (!e.ok())
                    emit toast(e.message);
            });
        });
    if (kind == "undecryptable")
        menu->addAction(QStringLiteral("Повторить расшифровку"), this, [this, m] {
            Core::instance()->call("retry_decrypt", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &v, const CoreError &e) {
                if (!e.ok())
                    emit toast(e.message);
                else if (!v.toObject().value("decrypted").toBool())
                    emit toast(v.toObject().value("message").toString());
            });
        });
    menu->addAction(QStringLiteral("Удалить у себя"), this, [this, m] {
        Core::instance()->call("delete_local_message", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
            if (!e.ok())
                emit toast(e.message);
        });
    });
    menu->popup(globalPos);
}

void MessageView::openFile(const QJsonObject &m)
{
    const bool video = isVideo(m);
    if (!video && m_copyBlocked)
        return;
    if (video && isViewed(m))
        return emit toast(QStringLiteral("Просмотрено"));
    emit toast(video ? QStringLiteral("Расшифровываем видео…") : QStringLiteral("Расшифровываем файл…"));
    const int generation = m_generation;
    Core::instance()->call("download_file", {{"message_id", m.value("id")}, {"external", !video}}, this, [this, m, video, generation](const QJsonValue &v, const CoreError &e) {
        if (generation != m_generation || !isVisible())
            return;
        if (!e.ok())
            return emit toast(e.message);
        const QString path = v.toObject().value("path").toString();
        const QString name = m.value("file").toObject().value("name").toString();
        // A video plays inside NeoChat: there is no reason for the system player to open a message.
        if (video) {
            // A view-once video goes to the protected window; when its player closes, the window
            // closes with it, and that is what tells the core the file has been seen.
            if (isOnce(m) || isTimed(m)) {
                SecureViewer *viewer = secureViewer(this, m, this);
                auto *player = new VideoViewer(viewer, path, name);
                QObject::connect(player, &QObject::destroyed, viewer, &QWidget::close);
                return;
            }
            showVideoFile(this, path, name);
            return;
        }
        if (!m_copyBlocked)
            openDownloadedAttachment(path, [this](const QString &msg) { emit toast(msg); });
    });
}

void MessageView::saveFile(const QJsonObject &m)
{
    if (m_copyBlocked)
        return;
    const QString name = m.value("file").toObject().value("name").toString();
    const QString id = m.value("id").toString();
    filepicker::save(this, QStringLiteral("Сохранить файл"), name, [this, id](const QString &dest) {
        Core::instance()->call("export_file", {{"message_id", id}, {"dest", dest}}, this, [this, dest](const QJsonValue &, const CoreError &e) {
            if (e.ok())
                markAttachmentFromInternet(dest);
            emit toast(e.ok() ? QStringLiteral("Файл сохранён") : e.message);
        });
    });
}

void MessageView::retry(const QJsonObject &m)
{
    Core::instance()->call("retry_message", {{"message_id", m.value("id")}}, this, [this](const QJsonValue &, const CoreError &e) {
        if (!e.ok())
            emit toast(e.message);
    });
}

// ---- quick reaction ----

QString quickReaction()
{
    return QSettings().value("chat/quickReaction", QString::fromUtf8("❤️")).toString();
}

QStringList quickReactionChoices()
{
    // 5 columns by 7 rows; the phones offer the same set.
    return QString::fromUtf8("❤️ 👍 🔥 😂 😮 😢 🙏 👏 🎉 😍 🤝 👀 👎 😡 🤔 😎 🥰 😘 🤩 😁 😭 🤯 😱 🥳 🤗 💯 ✨ ⚡ 💔 💪 🙌 👌 🤮 🥺 😴").split(' ', Qt::SkipEmptyParts);
}

void loadQuickReaction(QObject *ctx)
{
    Core::instance()->call("get_settings", {}, ctx, [](const QJsonValue &v, const CoreError &e) {
        const QString r = v.toObject().value("quick_reaction").toString();
        if (e.ok() && !r.isEmpty())
            QSettings().setValue("chat/quickReaction", r);
    });
}

#include "messages.moc"
