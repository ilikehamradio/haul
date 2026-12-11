// Qt start-up. QApplication (not QGuiApplication) is required by the
// org.kde.desktop Qt Quick style, which makes Kirigami look native.
#include <cstdio>
#include <QApplication>
#include <QDir>
#include <QFileInfo>
#include <QIcon>
#include <QLibraryInfo>
#include <QLocalServer>
#include <QLocalSocket>
#include <QStandardPaths>
#include <QQmlApplicationEngine>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTimer>
#include <QUrl>
#include <QVariantMap>

// Can this system run the Qt interface? The launcher (haul) asks before
// choosing it: one package ships both interfaces, and where KDE Frameworks 6
// is missing (e.g. Ubuntu 24.04) it uses GTK instead. Getting here at all
// means the Qt libraries loaded; this checks the QML modules Haul imports.
extern "C" int haul_qt_probe()
{
    QStringList dirs { QLibraryInfo::path(QLibraryInfo::QmlImportsPath) };
    for (const char *var : { "QML_IMPORT_PATH", "QML2_IMPORT_PATH" }) {
        dirs += qEnvironmentVariable(var).split(QLatin1Char(':'), Qt::SkipEmptyParts);
    }
    const char *modules[] = { "org/kde/kirigami", "QtQuick/Controls", "QtQuick/Layouts", "QtQuick/Dialogs" };
    int missing = 0;
    for (const char *m : modules) {
        bool found = false;
        for (const QString &d : dirs) {
            if (QFileInfo::exists(d + QLatin1Char('/') + QLatin1String(m) + QStringLiteral("/qmldir"))) {
                found = true;
                break;
            }
        }
        if (!found) {
            fprintf(stderr, "haul-qt: QML module %s not found\n", m);
            missing++;
        }
    }
    return missing == 0 ? 0 : 1;
}

extern "C" int haul_qt_main(int argc, char **argv, const char *page, const char *open, const char *dev_icons)
{
    QApplication app(argc, argv);
    QApplication::setApplicationName(QStringLiteral("haul"));
    QApplication::setApplicationDisplayName(QStringLiteral("Haul"));
    QApplication::setOrganizationName(QStringLiteral("haul"));
    QApplication::setDesktopFileName(QStringLiteral("org.haul.Haul"));
    if (dev_icons && *dev_icons) {
        QIcon::setThemeSearchPaths(QIcon::themeSearchPaths() << QString::fromUtf8(dev_icons));
        QIcon::setFallbackSearchPaths(QIcon::fallbackSearchPaths()
                                      << QString::fromUtf8(dev_icons) + QStringLiteral("/hicolor/scalable/apps"));
    }
    QApplication::setWindowIcon(QIcon::fromTheme(QStringLiteral("haul")));

    // One window per user: a second launch (e.g. a tray click, or a file
    // opened from the file manager) hands its requested page and file to the
    // running instance as "page\nfile" and exits. Not in snapshot mode.
    const bool snapshotMode = !qEnvironmentVariableIsEmpty("HAUL_SNAPSHOT");
    const QString socketPath = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation)
        + QStringLiteral("/haul-qt.sock");
    if (!snapshotMode) {
        QLocalSocket probe;
        probe.connectToServer(socketPath);
        if (probe.waitForConnected(500)) {
            probe.write(QByteArray(page ? page : "") + "\n" + QByteArray(open ? open : "") + "\n");
            probe.waitForBytesWritten(500);
            probe.disconnectFromServer();
            return 0;
        }
        QLocalServer::removeServer(socketPath); // stale socket from a crash
    }

    if (qEnvironmentVariableIsEmpty("QT_QUICK_CONTROLS_STYLE")) {
        const bool kdeStyle = QFileInfo::exists(QLibraryInfo::path(QLibraryInfo::QmlImportsPath) + QStringLiteral("/org/kde/desktop"));
        QQuickStyle::setStyle(kdeStyle ? QStringLiteral("org.kde.desktop") : QStringLiteral("Fusion"));
    }

    QQmlApplicationEngine engine;
    engine.setInitialProperties({
        {QStringLiteral("startPage"), QString::fromUtf8(page ? page : "")},
        {QStringLiteral("startOpen"), QString::fromUtf8(open ? open : "")},
        {QStringLiteral("startDetails"), qEnvironmentVariable("HAUL_SNAPSHOT_DETAILS")},
        {QStringLiteral("startJob"), qEnvironmentVariable("HAUL_SNAPSHOT_JOB")},
        {QStringLiteral("startCategory"), qEnvironmentVariable("HAUL_SNAPSHOT_CATEGORY")},
        {QStringLiteral("startSearch"), qEnvironmentVariable("HAUL_SNAPSHOT_SEARCH")},
    });
    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app,
                     []() { QCoreApplication::exit(1); }, Qt::QueuedConnection);
    engine.loadFromModule("org.haul.app", "Main");

    QLocalServer server;
    if (!snapshotMode && !engine.rootObjects().isEmpty() && server.listen(socketPath)) {
        QObject *root = engine.rootObjects().first();
        QObject::connect(&server, &QLocalServer::newConnection, &app, [&server, root]() {
            QLocalSocket *client = server.nextPendingConnection();
            // Read the whole request: it may arrive in more than one chunk.
            auto *buf = new QByteArray;
            QObject::connect(client, &QLocalSocket::readyRead, client, [client, buf]() { buf->append(client->readAll()); });
            QObject::connect(client, &QLocalSocket::disconnected, client, [client, buf, root]() {
                buf->append(client->readAll());
                const QStringList parts = QString::fromUtf8(*buf).split(QLatin1Char('\n'));
                delete buf;
                QMetaObject::invokeMethod(root, "activateFromLauncher", Q_ARG(QVariant, parts.value(0).trimmed()),
                                          Q_ARG(QVariant, parts.value(1)));
            });
            QObject::connect(client, &QLocalSocket::disconnected, client, &QObject::deleteLater);
        });
    }

    // Development aid: HAUL_SNAPSHOT=/path.png grabs the window and quits.
    const QString snap = qEnvironmentVariable("HAUL_SNAPSHOT");
    if (!snap.isEmpty() && !engine.rootObjects().isEmpty()) {
        auto *win = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
        const QString size = qEnvironmentVariable("HAUL_SNAPSHOT_SIZE");  // e.g. 1150x2400
        if (win && size.contains(QLatin1Char('x')))
            win->resize(size.section(QLatin1Char('x'), 0, 0).toInt(), size.section(QLatin1Char('x'), 1, 1).toInt());
        const int delay = qEnvironmentVariableIntValue("HAUL_SNAPSHOT_DELAY");
        QTimer::singleShot((delay > 0 ? delay : 6) * 1000, &app, [win, snap]() {
            if (win)
                win->grabWindow().save(snap);
            QCoreApplication::quit();
        });
    }
    return app.exec();
}
