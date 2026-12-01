// Qt start-up. QApplication (not QGuiApplication) is required by the
// org.kde.desktop Qt Quick style, which makes Kirigami look native.
#include <QApplication>
#include <QDir>
#include <QFileInfo>
#include <QIcon>
#include <QLocalServer>
#include <QLocalSocket>
#include <QStandardPaths>
#include <QQmlApplicationEngine>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTimer>
#include <QUrl>
#include <QVariantMap>

extern "C" int haul_qt_main(int argc, char **argv, const char *page, const char *dev_icons)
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

    // One window per user: a second launch (e.g. a tray click) hands its
    // requested page to the running instance and exits. Not in snapshot mode.
    const bool snapshotMode = !qEnvironmentVariableIsEmpty("HAUL_SNAPSHOT");
    const QString socketPath = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation)
        + QStringLiteral("/haul-qt.sock");
    if (!snapshotMode) {
        QLocalSocket probe;
        probe.connectToServer(socketPath);
        if (probe.waitForConnected(500)) {
            probe.write(QByteArray(page ? page : "") + "\n");
            probe.waitForBytesWritten(500);
            probe.disconnectFromServer();
            return 0;
        }
        QLocalServer::removeServer(socketPath); // stale socket from a crash
    }

    if (qEnvironmentVariableIsEmpty("QT_QUICK_CONTROLS_STYLE")) {
        const bool kdeStyle = QFileInfo::exists(QStringLiteral("/usr/lib/qt6/qml/org/kde/desktop"))
            || QFileInfo::exists(QStringLiteral("/usr/lib64/qt6/qml/org/kde/desktop"))
            || QFileInfo::exists(QStringLiteral("/usr/lib/x86_64-linux-gnu/qt6/qml/org/kde/desktop"));
        QQuickStyle::setStyle(kdeStyle ? QStringLiteral("org.kde.desktop") : QStringLiteral("Fusion"));
    }

    QQmlApplicationEngine engine;
    engine.setInitialProperties({
        {QStringLiteral("startPage"), QString::fromUtf8(page ? page : "")},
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
            QObject::connect(client, &QLocalSocket::readyRead, client, [client, root]() {
                const QString requested = QString::fromUtf8(client->readAll()).trimmed();
                QMetaObject::invokeMethod(root, "activateFromLauncher", Q_ARG(QVariant, requested));
                client->disconnectFromServer();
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
