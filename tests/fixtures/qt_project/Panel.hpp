#pragma once
#if defined(__aarch64__) && !defined(Q_MOC_RUN)
// Qt 6.8's qyieldcpu.h uses the ACLE __yield intrinsic.
#include <arm_acle.h>
#endif
#include <QtCore/QObject>
#include <QtCore/QString>

namespace Gallery {
class Panel : public QObject {
    Q_OBJECT
    Q_CLASSINFO("role", "gallery")
    Q_PROPERTY(int level READ level WRITE setLevel NOTIFY levelChanged)
    Q_PROPERTY(QString title READ title WRITE setTitle NOTIFY titleChanged)
public:
    enum class Mode { Compact = 2, Wide = 5, Full = 8 };
    Q_ENUM(Mode)
    int level() const { return current; }
    QString title() const { return caption; }
    Q_INVOKABLE int bounded(int input) const;
public slots:
    void setLevel(int input);
    void setTitle(const QString &text);
    void toggle(Mode next);
signals:
    void levelChanged(int value);
    void titleChanged(const QString &text);
private:
    friend struct FixtureLayout;
    int current = 0;
    QString caption;
    Mode mode = Mode::Compact;
};

class Inspector final : public Panel {
    Q_OBJECT
    Q_PROPERTY(bool active READ active NOTIFY activeChanged)
public:
    bool active() const { return selected; }
    Q_INVOKABLE int scale(int value, int factor);
public slots:
    void select(int row);
    void select(const QString &name);
signals:
    void activeChanged(bool active);
private:
    friend struct FixtureLayout;
    bool selected = false;
};
}
