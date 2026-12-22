// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
#include "BorealClient.h"

#include <QCommandLineOption>
#include <QCommandLineParser>
#include <QCoreApplication>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQuickStyle>
#include <QUrl>
#include <QVariant>
#include <QtQml>

#include <cstring>

namespace {

bool isHeadlessInfoInvocation(int argc, char *argv[]) {
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--version") == 0
            || std::strcmp(argv[i], "-v") == 0
            || std::strcmp(argv[i], "--help") == 0
            || std::strcmp(argv[i], "-h") == 0
            || std::strcmp(argv[i], "--help-all") == 0) {
            return true;
        }
    }
    return false;
}

void configureAppMetadata(QCoreApplication &app) {
    app.setOrganizationName(QStringLiteral("Boreal"));
    app.setOrganizationDomain(QStringLiteral("boreal.dev"));
    app.setApplicationName(QStringLiteral("boreal-qt"));
    app.setApplicationVersion(QStringLiteral(BOREAL_QT_VERSION));
}

void configureCliParser(QCommandLineParser &parser, QCommandLineOption &powerOption) {
    parser.setApplicationDescription(QStringLiteral(
        "Boreal Qt6/QML frontend — thin KDE Plasma Wayland client talking asynchronously "
        "over Session D-Bus to dev.boreal.Store1 (zero Rust FFI, zero SQLite linking)."));
    parser.addHelpOption();
    parser.addVersionOption();
    parser.addOption(powerOption);
}

} // namespace

int main(int argc, char *argv[]) {
    QCommandLineOption powerOption(
        {QStringLiteral("p"), QStringLiteral("power-mode")},
        QStringLiteral("Launch with progressive-disclosure Power Mode enabled."));

    // Handle --version / --help cleanly even in headless environments without a Wayland/X11 display.
    if (isHeadlessInfoInvocation(argc, argv)) {
        QCoreApplication coreApp(argc, argv);
        configureAppMetadata(coreApp);
        QCommandLineParser parser;
        configureCliParser(parser, powerOption);
        parser.process(coreApp);
        return 0;
    }

    QGuiApplication app(argc, argv);
    configureAppMetadata(app);
    QGuiApplication::setApplicationDisplayName(QStringLiteral("Boreal"));
    QGuiApplication::setDesktopFileName(QStringLiteral("dev.boreal.StoreQt"));

    QCommandLineParser parser;
    configureCliParser(parser, powerOption);
    parser.process(app);

    // Let KDE Plasma's QPA select Breeze/org.kde.desktop automatically; fall back cleanly elsewhere.
    if (qEnvironmentVariableIsEmpty("QT_QUICK_CONTROLS_STYLE")) {
        QQuickStyle::setFallbackStyle(QStringLiteral("Fusion"));
    }

    qmlRegisterUncreatableType<boreal::SearchResultModel>(
        "Boreal.Models", 1, 0, "SearchResultModel",
        QStringLiteral("Owned by BorealClient"));
    qmlRegisterUncreatableType<boreal::UpdateItemModel>(
        "Boreal.Models", 1, 0, "UpdateItemModel",
        QStringLiteral("Owned by BorealClient"));
    qmlRegisterUncreatableType<boreal::QueueModel>(
        "Boreal.Models", 1, 0, "QueueModel",
        QStringLiteral("Owned by BorealClient"));

    boreal::BorealClient client(parser.isSet(powerOption));

    QQmlApplicationEngine engine;
    engine.setInitialProperties({
        {QStringLiteral("client"), QVariant::fromValue(&client)},
    });

    const QUrl mainQmlUrl(QStringLiteral("qrc:/qml/Main.qml"));
    QObject::connect(
        &engine,
        &QQmlApplicationEngine::objectCreationFailed,
        &app,
        []() { QCoreApplication::exit(-1); },
        Qt::QueuedConnection);

    engine.load(mainQmlUrl);
    if (engine.rootObjects().isEmpty()) {
        return -1;
    }

    return app.exec();
}
