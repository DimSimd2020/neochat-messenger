#pragma once

#include <QJsonObject>
#include <QPlainTextEdit>
#include <QTimer>
#include <vector>
#include <QVariantAnimation>
#include <QWidget>

namespace ui {
class IconButton;
}
class SendButton;
class QCompleter;
class VoiceRecorder;

class ComposerEdit : public QPlainTextEdit {
    Q_OBJECT
public:
    explicit ComposerEdit(QWidget *parent = nullptr);
    bool enterSends = true;
    bool protectSelection = false;

signals:
    void submit();
    void filesDropped(const QStringList &paths);
    void imagePasted(const QImage &image);

protected:
    void keyPressEvent(QKeyEvent *e) override;
    void contextMenuEvent(QContextMenuEvent *e) override;
    void insertFromMimeData(const QMimeData *source) override;
    bool canInsertFromMimeData(const QMimeData *source) const override;

private:
    // One formatting mark the selection can be wrapped in; the core parses every one of them.
    struct Mark {
        QString title, open, close;
    };
    static const QList<Mark> &marks();
    void wrap(const Mark &mark);
};

// Message input: attach, text, emoji; the send arrow appears with the first
// non-space character (240 ms) and is absent from Tab order while hidden.
class Composer : public QWidget {
    Q_OBJECT
public:
    explicit Composer(QWidget *parent = nullptr);
    void setDraft(const QString &text);
    void setConversation(const QString &id);
    QString text() const;
    void setBlocked(bool blocked);
    void setCopyBlocked(bool blocked);
    void setReply(const QJsonObject &msg);
    void clearReply();
    // Edit mode: the field holds the message text; send changes the message instead of sending a new one.
    void setEdit(const QJsonObject &msg);
    bool editing() const { return m_editing; }
    QString replyId() const { return m_editing ? QString() : m_reply.value("id").toString(); }
    void setEnterSends(bool on) { m_edit->enterSends = on; }
    void focusInput() { m_edit->setFocus(Qt::OtherFocusReason); }
    QSize sizeHint() const override;
    QSize minimumSizeHint() const override { return sizeHint(); }
    bool recording() const { return m_rec != nullptr; }
    // Throws a voice recording away (switching chats, signing out).
    void cancelRecording();

signals:
    void send(const QString &text, const QString &replyTo);
    void edited(const QString &id, const QString &text);
    void attach();
    void filesDropped(const QStringList &paths);
    void imagePasted(const QImage &image);
    void draftChanged(const QString &text);
    void typing();
    // A voice message was recorded: an .m4a file, its length and the loudness bars.
    void voiceRecorded(const QString &path, qint64 durationMs, const QByteArray &wave, const QString &replyTo);
    void circleRequested();
    void notice(const QString &text);

protected:
    void paintEvent(QPaintEvent *) override;
    void resizeEvent(QResizeEvent *) override;
    void keyPressEvent(QKeyEvent *) override;
    bool eventFilter(QObject *o, QEvent *e) override;

private:
    void onTextChanged();
    void updateSendState(bool animated);
    void relayout();
    void submit();
    void openEmoji();
    int editHeight() const;
    void startVoice();
    void finishVoice();
    void updateRecordButtons();

    ComposerEdit *m_edit;
    ui::IconButton *m_attach;
    ui::IconButton *m_emoji;
    ui::IconButton *m_cancelReply;
    SendButton *m_send;
    ui::IconButton *m_mic;
    ui::IconButton *m_circle;
    ui::IconButton *m_recTrash;
    VoiceRecorder *m_rec = nullptr;
    QTimer m_recTick;
    std::vector<qreal> m_levels;
    QVariantAnimation m_progress;
    QVariantAnimation m_replyAnim;
    QJsonObject m_reply;
    bool m_editing = false;
    bool m_copyBlocked = false;
    QString m_savedDraft;
    bool m_hasText = false;
    bool m_blocked = false;
    bool m_settingDraft = false;
    QTimer *m_draftTimer;
    QCompleter *m_mentions;
    QString m_conversationId;
};
