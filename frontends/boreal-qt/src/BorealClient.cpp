// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
#include "BorealClient.h"

#include <QDBusConnection>
#include <QDBusError>
#include <QDBusPendingCall>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QJsonValue>
#include <QLocale>

namespace boreal {

namespace {

constexpr auto kBusName = "dev.boreal.Store1";
constexpr auto kBusPath = "/dev/boreal/Store1";
constexpr auto kIfaceCatalog = "dev.boreal.Store1.Catalog";
constexpr auto kIfaceUpdates = "dev.boreal.Store1.Updates";
constexpr auto kIfaceTransactions = "dev.boreal.Store1.Transactions";
constexpr auto kIfacePermissions = "dev.boreal.Store1.Permissions";

constexpr int kDefaultTimeoutMs = 15000;
constexpr int kUpdatesTimeoutMs = 60000;
constexpr int kSyncTimeoutMs = 180000;

constexpr qint64 kSourceBitRpmFedora = 1LL << 0;
constexpr qint64 kSourceBitRpmThirdParty = 1LL << 1;
constexpr qint64 kSourceBitFlatpakFlathub = 1LL << 2;
constexpr qint64 kSourceBitFlatpakFedoraOci = 1LL << 3;
constexpr qint64 kSourceBitFlatpakOther = 1LL << 4;
constexpr qint64 kSourceBitHomebrew = 1LL << 5;
constexpr qint64 kSourceBitAppImage = 1LL << 6;
constexpr qint64 kSourceBitDistrobox = 1LL << 7;

QString formatByteSize(quint64 bytes) {
    if (bytes == 0) {
        return QStringLiteral("0 B");
    }
    static constexpr const char *kUnits[] = {"B", "KiB", "MiB", "GiB", "TiB"};
    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }
    const int precision = (unit == 0) ? 0 : (value >= 100.0 ? 0 : 1);
    return QStringLiteral("%1 %2")
        .arg(QString::number(value, 'f', precision), QLatin1String(kUnits[unit]));
}

int parseTrustTierRank(const QJsonValue &val) {
    if (val.isDouble()) {
        const int n = val.toInt(5);
        return (n >= 1 && n <= 5) ? n : 5;
    }
    const QString s = val.toString();
    if (s == QLatin1String("Tier1OfficialOrVerifiedFoss")) {
        return 1;
    }
    if (s == QLatin1String("Tier2VerifiedUpstreamBinary")) {
        return 2;
    }
    if (s == QLatin1String("Tier3CommunityPackaged")) {
        return 3;
    }
    if (s == QLatin1String("Tier4UnreviewedThirdParty")) {
        return 4;
    }
    return 5;
}

QString trustTierLabel(int tier) {
    switch (tier) {
    case 1:
        return QStringLiteral("Tier 1 · Official / Verified FOSS");
    case 2:
        return QStringLiteral("Tier 2 · Verified Upstream Binary");
    case 3:
        return QStringLiteral("Tier 3 · Community Packaged");
    case 4:
        return QStringLiteral("Tier 4 · Unreviewed Third-Party");
    default:
        return QStringLiteral("Tier 5 · Unverified Local");
    }
}

QString trustTierShortPill(int tier) {
    switch (tier) {
    case 1:
        return QStringLiteral("Tier 1 · Official");
    case 2:
        return QStringLiteral("Tier 2 · Verified");
    case 3:
        return QStringLiteral("Tier 3 · Community");
    case 4:
        return QStringLiteral("Tier 4 · 3rd-Party");
    default:
        return QStringLiteral("Tier 5 · Unverified");
    }
}

QString confinementLabel(const QString &tier) {
    if (tier == QLatin1String("strict_sandbox")) {
        return QStringLiteral("Strict Sandbox (Portals Only)");
    }
    if (tier == QLatin1String("scoped_sandbox_tight")) {
        return QStringLiteral("Scoped Sandbox");
    }
    if (tier == QLatin1String("scoped_sandbox_broad")) {
        return QStringLiteral("Scoped Sandbox (Broad Access)");
    }
    if (tier == QLatin1String("escape_capable_sandbox")) {
        return QStringLiteral("Broad Host Access (Sandbox Escape)");
    }
    return QStringLiteral("Unsandboxed Host Package");
}

QString waylandFitLabel(const QString &fit) {
    const QString lower = fit.toLower();
    if (lower == QLatin1String("wayland_native")) {
        return QStringLiteral("Wayland Native");
    }
    if (lower == QLatin1String("wayland_ready_needs_toggle")) {
        return QStringLiteral("Wayland Ready (Toggle Available)");
    }
    if (lower == QLatin1String("x_wayland_legacy") || lower == QLatin1String("xwayland_legacy")) {
        return QStringLiteral("XWayland Legacy");
    }
    if (lower == QLatin1String("terminal_or_headless")) {
        return QStringLiteral("CLI / Terminal");
    }
    return QStringLiteral("Display Fit Unknown");
}

QString appKindLabel(const QString &kind) {
    if (kind == QLatin1String("desktop")) {
        return QStringLiteral("Desktop App");
    }
    if (kind == QLatin1String("console")) {
        return QStringLiteral("Console App");
    }
    if (kind == QLatin1String("cli_curated")) {
        return QStringLiteral("Curated CLI");
    }
    if (kind == QLatin1String("cli_tool")) {
        return QStringLiteral("CLI Tool");
    }
    if (kind == QLatin1String("addon")) {
        return QStringLiteral("Add-on");
    }
    if (kind == QLatin1String("font")) {
        return QStringLiteral("Font");
    }
    if (kind == QLatin1String("shell_extension")) {
        return QStringLiteral("Shell Extension");
    }
    if (kind == QLatin1String("runtime")) {
        return QStringLiteral("Runtime");
    }
    if (kind == QLatin1String("library")) {
        return QStringLiteral("Library");
    }
    if (kind == QLatin1String("meta_group")) {
        return QStringLiteral("Package Group");
    }
    return kind.isEmpty() ? QStringLiteral("Package") : kind;
}

QString sourceKindLabel(const QString &kind) {
    if (kind == QLatin1String("rpm")) {
        return QStringLiteral("Fedora RPM");
    }
    if (kind == QLatin1String("flatpak")) {
        return QStringLiteral("Flatpak");
    }
    if (kind == QLatin1String("rpm_ostree")) {
        return QStringLiteral("rpm-ostree");
    }
    if (kind == QLatin1String("bootc")) {
        return QStringLiteral("bootc");
    }
    if (kind == QLatin1String("homebrew")) {
        return QStringLiteral("Homebrew");
    }
    if (kind == QLatin1String("distrobox")) {
        return QStringLiteral("Distrobox");
    }
    if (kind == QLatin1String("appimage")) {
        return QStringLiteral("AppImage");
    }
    return kind.isEmpty() ? QStringLiteral("Unknown") : kind;
}

QString hostModeLabel(const QString &mode) {
    if (mode == QLatin1String("mutable_fedora")) {
        return QStringLiteral("Mutable Workstation");
    }
    if (mode == QLatin1String("atomic_rpm_ostree")) {
        return QStringLiteral("Atomic rpm-ostree");
    }
    if (mode == QLatin1String("atomic_bootc")) {
        return QStringLiteral("Atomic bootc");
    }
    if (mode == QLatin1String("universal_blue")) {
        return QStringLiteral("Universal Blue");
    }
    return mode;
}

QString txStateLabel(const QString &state) {
    if (state == QLatin1String("queued")) {
        return QStringLiteral("Queued");
    }
    if (state == QLatin1String("preflight")) {
        return QStringLiteral("Preflight");
    }
    if (state == QLatin1String("resolving")) {
        return QStringLiteral("Resolving");
    }
    if (state == QLatin1String("awaiting_auth")) {
        return QStringLiteral("Awaiting Auth");
    }
    if (state == QLatin1String("downloading")) {
        return QStringLiteral("Downloading");
    }
    if (state == QLatin1String("staging")) {
        return QStringLiteral("Staging");
    }
    if (state == QLatin1String("committing")) {
        return QStringLiteral("Committing");
    }
    if (state == QLatin1String("post_verify")) {
        return QStringLiteral("Verifying");
    }
    if (state == QLatin1String("staged_reboot")) {
        return QStringLiteral("Staged for Reboot");
    }
    if (state == QLatin1String("committed")) {
        return QStringLiteral("Completed");
    }
    if (state == QLatin1String("paused")) {
        return QStringLiteral("Paused");
    }
    if (state == QLatin1String("canceled")) {
        return QStringLiteral("Canceled");
    }
    if (state == QLatin1String("failed")) {
        return QStringLiteral("Failed");
    }
    if (state == QLatin1String("interrupted_recoverable")) {
        return QStringLiteral("Interrupted (Recoverable)");
    }
    return state;
}

bool isTerminalTxState(const QString &state) {
    return state == QLatin1String("committed")
        || state == QLatin1String("canceled")
        || state == QLatin1String("failed");
}

QStringList decodeSourceMaskLabels(qint64 mask) {
    QStringList sources;
    if (mask & kSourceBitFlatpakFlathub) {
        sources.append(QStringLiteral("Flathub"));
    }
    if (mask & kSourceBitFlatpakFedoraOci) {
        sources.append(QStringLiteral("Fedora Flatpak"));
    }
    if (mask & kSourceBitFlatpakOther) {
        sources.append(QStringLiteral("Flatpak"));
    }
    if (mask & kSourceBitRpmFedora) {
        sources.append(QStringLiteral("Fedora RPM"));
    }
    if (mask & kSourceBitRpmThirdParty) {
        sources.append(QStringLiteral("3rd-Party RPM"));
    }
    if (mask & kSourceBitHomebrew) {
        sources.append(QStringLiteral("Homebrew"));
    }
    if (mask & kSourceBitAppImage) {
        sources.append(QStringLiteral("AppImage"));
    }
    if (mask & kSourceBitDistrobox) {
        sources.append(QStringLiteral("Distrobox"));
    }
    return sources;
}

QStringList jsonArrayToStringList(const QJsonArray &arr) {
    QStringList out;
    out.reserve(arr.size());
    for (const QJsonValue &v : arr) {
        const QString s = v.toString();
        if (!s.isEmpty()) {
            out.append(s);
        }
    }
    return out;
}

QString summarizeTargetsJson(const QString &targetsJson) {
    QJsonParseError err {};
    const QJsonDocument doc = QJsonDocument::fromJson(targetsJson.toUtf8(), &err);
    if (err.error != QJsonParseError::NoError) {
        return targetsJson;
    }
    if (doc.isArray()) {
        const QStringList list = jsonArrayToStringList(doc.array());
        if (list.isEmpty()) {
            return QStringLiteral("System packages");
        }
        if (list.size() <= 3) {
            return list.join(QStringLiteral(", "));
        }
        return QStringLiteral("%1, %2 +%3 more")
            .arg(list.at(0), list.at(1), QString::number(list.size() - 2));
    }
    return targetsJson;
}

bool isConnectionLossError(const QDBusError &error) {
    if (error.name().startsWith(QLatin1String("org.freedesktop.DBus.Error.Spawn."))) {
        return true;
    }
    switch (error.type()) {
    case QDBusError::ServiceUnknown:
    case QDBusError::Disconnected:
    case QDBusError::NoReply:
    case QDBusError::NoServer:
    case QDBusError::UnknownObject:
        return true;
    default:
        return false;
    }
}

QString formatDbusFailure(const QDBusError &error) {
    if (error.type() == QDBusError::ServiceUnknown
        || error.name().startsWith(QLatin1String("org.freedesktop.DBus.Error.Spawn."))) {
        return QStringLiteral(
            "Unable to reach boreald (dev.boreal.Store1) on the Session D-Bus. "
            "Start boreald or click Reconnect once the daemon is available.");
    }
    if (!error.message().isEmpty()) {
        return QStringLiteral("D-Bus error (%1): %2").arg(error.name(), error.message());
    }
    return QStringLiteral("D-Bus error: %1").arg(error.name());
}

UpdateListItem parseUpdateItem(const QJsonObject &obj, const QString &lane, bool isOfflineLane) {
    UpdateListItem item;
    item.canonicalId = obj.value(QStringLiteral("canonical_id")).toString();
    item.pkgName = obj.value(QStringLiteral("pkg_name")).toString();
    item.arch = obj.value(QStringLiteral("arch")).toString();
    item.sourceKind = obj.value(QStringLiteral("source_kind")).toString();
    item.origin = obj.value(QStringLiteral("origin")).toString();
    item.sourceLabel = (item.origin.compare(QLatin1String("fwupd"), Qt::CaseInsensitive) == 0)
        ? QStringLiteral("Firmware (fwupd)")
        : sourceKindLabel(item.sourceKind);
    item.scope = obj.value(QStringLiteral("scope")).toString();
    item.installedEvr = obj.value(QStringLiteral("installed_evr")).toString();
    item.availableEvr = obj.value(QStringLiteral("available_evr")).toString();
    const qint64 rawBytes = obj.value(QStringLiteral("download_bytes")).toInteger(0);
    item.downloadBytes = rawBytes > 0 ? static_cast<quint64>(rawBytes) : 0ULL;
    item.downloadSizeText = item.downloadBytes > 0
        ? formatByteSize(item.downloadBytes)
        : QStringLiteral("Size varies");
    item.isSecurity = obj.value(QStringLiteral("is_security")).toBool(false);
    item.advisoryIds = jsonArrayToStringList(obj.value(QStringLiteral("advisory_ids")).toArray());
    item.requiresReboot = obj.value(QStringLiteral("requires_reboot_hint")).toBool(false);
    item.summary = obj.value(QStringLiteral("summary")).toString();
    item.lane = lane;
    item.isOfflineLane = isOfflineLane;
    return item;
}

} // namespace

// ============================================================================
// SearchResultModel
// ============================================================================

SearchResultModel::SearchResultModel(QObject *parent)
    : QAbstractListModel(parent) {}

int SearchResultModel::rowCount(const QModelIndex &parent) const {
    if (parent.isValid()) {
        return 0;
    }
    return static_cast<int>(m_items.size());
}

QVariant SearchResultModel::data(const QModelIndex &index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_items.size()) {
        return {};
    }
    const SearchHitItem &it = m_items.at(index.row());
    switch (role) {
    case CanonicalIdRole:
        return it.canonicalId;
    case DisplayNameRole:
        return it.displayName;
    case SummaryRole:
        return it.summary;
    case AppKindRole:
        return it.appKind;
    case AppKindLabelRole:
        return it.appKindLabel;
    case TrustTierRole:
        return it.trustTier;
    case TrustLabelRole:
        return it.trustLabel;
    case IsVerifiedRole:
        return it.isVerified;
    case IsFossRole:
        return it.isFoss;
    case SourceMaskRole:
        return it.sourceMask;
    case InstalledMaskRole:
        return it.installedMask;
    case IsInstalledRole:
        return it.isInstalled;
    case SourceCountRole:
        return it.sourceCount;
    case SourcesSummaryRole:
        return it.sourcesSummary;
    case HasUpdateRole:
        return it.hasUpdate;
    case HasSecurityUpdateRole:
        return it.hasSecurityUpdate;
    case IconLocalPathRole:
        return it.iconLocalPath;
    case AccentColorRole:
        return it.accentColor;
    case MatchedBinaryRole:
        return it.matchedBinary;
    case ScoreRole:
        return it.score;
    case ConfinementHintRole:
        return it.confinementHint;
    case DisplayFitHintRole:
        return it.displayFitHint;
    default:
        return {};
    }
}

QHash<int, QByteArray> SearchResultModel::roleNames() const {
    return {
        {CanonicalIdRole, "canonicalId"},
        {DisplayNameRole, "displayName"},
        {SummaryRole, "summary"},
        {AppKindRole, "appKind"},
        {AppKindLabelRole, "appKindLabel"},
        {TrustTierRole, "trustTier"},
        {TrustLabelRole, "trustLabel"},
        {IsVerifiedRole, "isVerified"},
        {IsFossRole, "isFoss"},
        {SourceMaskRole, "sourceMask"},
        {InstalledMaskRole, "installedMask"},
        {IsInstalledRole, "isInstalled"},
        {SourceCountRole, "sourceCount"},
        {SourcesSummaryRole, "sourcesSummary"},
        {HasUpdateRole, "hasUpdate"},
        {HasSecurityUpdateRole, "hasSecurityUpdate"},
        {IconLocalPathRole, "iconLocalPath"},
        {AccentColorRole, "accentColor"},
        {MatchedBinaryRole, "matchedBinary"},
        {ScoreRole, "score"},
        {ConfinementHintRole, "confinementHint"},
        {DisplayFitHintRole, "displayFitHint"},
    };
}

void SearchResultModel::setItems(QVector<SearchHitItem> items) {
    beginResetModel();
    m_items = std::move(items);
    endResetModel();
    emit countChanged();
}

void SearchResultModel::clear() {
    if (m_items.isEmpty()) {
        return;
    }
    beginResetModel();
    m_items.clear();
    endResetModel();
    emit countChanged();
}

// ============================================================================
// UpdateItemModel
// ============================================================================

UpdateItemModel::UpdateItemModel(QObject *parent)
    : QAbstractListModel(parent) {}

int UpdateItemModel::rowCount(const QModelIndex &parent) const {
    if (parent.isValid()) {
        return 0;
    }
    return static_cast<int>(m_items.size());
}

QVariant UpdateItemModel::data(const QModelIndex &index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_items.size()) {
        return {};
    }
    const UpdateListItem &it = m_items.at(index.row());
    switch (role) {
    case CanonicalIdRole:
        return it.canonicalId;
    case PkgNameRole:
        return it.pkgName;
    case ArchRole:
        return it.arch;
    case SourceKindRole:
        return it.sourceKind;
    case SourceLabelRole:
        return it.sourceLabel;
    case OriginRole:
        return it.origin;
    case ScopeRole:
        return it.scope;
    case InstalledEvrRole:
        return it.installedEvr;
    case AvailableEvrRole:
        return it.availableEvr;
    case DownloadBytesRole:
        return QVariant::fromValue(it.downloadBytes);
    case DownloadSizeTextRole:
        return it.downloadSizeText;
    case IsSecurityRole:
        return it.isSecurity;
    case AdvisoryIdsRole:
        return it.advisoryIds;
    case RequiresRebootRole:
        return it.requiresReboot;
    case SummaryRole:
        return it.summary;
    case LaneRole:
        return it.lane;
    case IsOfflineLaneRole:
        return it.isOfflineLane;
    default:
        return {};
    }
}

QHash<int, QByteArray> UpdateItemModel::roleNames() const {
    return {
        {CanonicalIdRole, "canonicalId"},
        {PkgNameRole, "pkgName"},
        {ArchRole, "arch"},
        {SourceKindRole, "sourceKind"},
        {SourceLabelRole, "sourceLabel"},
        {OriginRole, "origin"},
        {ScopeRole, "scope"},
        {InstalledEvrRole, "installedEvr"},
        {AvailableEvrRole, "availableEvr"},
        {DownloadBytesRole, "downloadBytes"},
        {DownloadSizeTextRole, "downloadSizeText"},
        {IsSecurityRole, "isSecurity"},
        {AdvisoryIdsRole, "advisoryIds"},
        {RequiresRebootRole, "requiresReboot"},
        {SummaryRole, "summary"},
        {LaneRole, "lane"},
        {IsOfflineLaneRole, "isOfflineLane"},
    };
}

void UpdateItemModel::setItems(QVector<UpdateListItem> items) {
    beginResetModel();
    m_items = std::move(items);
    endResetModel();
    emit countChanged();
}

void UpdateItemModel::clear() {
    if (m_items.isEmpty()) {
        return;
    }
    beginResetModel();
    m_items.clear();
    endResetModel();
    emit countChanged();
}

// ============================================================================
// QueueModel
// ============================================================================

QueueModel::QueueModel(QObject *parent)
    : QAbstractListModel(parent) {}

int QueueModel::rowCount(const QModelIndex &parent) const {
    if (parent.isValid()) {
        return 0;
    }
    return static_cast<int>(m_items.size());
}

QVariant QueueModel::data(const QModelIndex &index, int role) const {
    if (!index.isValid() || index.row() < 0 || index.row() >= m_items.size()) {
        return {};
    }
    const QueueTxItem &it = m_items.at(index.row());
    switch (role) {
    case TxIdRole:
        return it.txId;
    case StateRole:
        return it.state;
    case StateLabelRole:
        return it.stateLabel;
    case PhaseCancellableRole:
        return it.phaseCancellable;
    case IsTerminalRole:
        return it.isTerminal;
    case BackendRole:
        return it.backend;
    case OperationRole:
        return it.operation;
    case ScopeRole:
        return it.scope;
    case LaneRole:
        return it.lane;
    case LaneLabelRole:
        return it.laneLabel;
    case TargetsSummaryRole:
        return it.targetsSummary;
    case ProgressPctRole:
        return it.progressPct;
    case BytesDoneRole:
        return it.bytesDone;
    case BytesTotalRole:
        return it.bytesTotal;
    case TransferProgressTextRole:
        return it.transferProgressText;
    case ErrorCodeRole:
        return it.errorCode;
    case ErrorDetailRole:
        return it.errorDetail;
    case UpdatedAtRole:
        return it.updatedAt;
    default:
        return {};
    }
}

QHash<int, QByteArray> QueueModel::roleNames() const {
    return {
        {TxIdRole, "txId"},
        {StateRole, "txState"},
        {StateLabelRole, "stateLabel"},
        {PhaseCancellableRole, "phaseCancellable"},
        {IsTerminalRole, "isTerminal"},
        {BackendRole, "backend"},
        {OperationRole, "operation"},
        {ScopeRole, "scope"},
        {LaneRole, "lane"},
        {LaneLabelRole, "laneLabel"},
        {TargetsSummaryRole, "targetsSummary"},
        {ProgressPctRole, "progressPct"},
        {BytesDoneRole, "bytesDone"},
        {BytesTotalRole, "bytesTotal"},
        {TransferProgressTextRole, "transferProgressText"},
        {ErrorCodeRole, "errorCode"},
        {ErrorDetailRole, "errorDetail"},
        {UpdatedAtRole, "updatedAt"},
    };
}

void QueueModel::setItems(QVector<QueueTxItem> items) {
    beginResetModel();
    m_items = std::move(items);
    endResetModel();
    emit countChanged();
}

void QueueModel::clear() {
    if (m_items.isEmpty()) {
        return;
    }
    beginResetModel();
    m_items.clear();
    endResetModel();
    emit countChanged();
}

// ============================================================================
// BorealClient
// ============================================================================

BorealClient::BorealClient(bool initialPowerMode, QObject *parent)
    : QObject(parent)
    , m_serviceWatcher(
          QLatin1String(kBusName),
          QDBusConnection::sessionBus(),
          QDBusServiceWatcher::WatchForRegistration | QDBusServiceWatcher::WatchForUnregistration,
          this)
    , m_hostSummary(QStringLiteral("Connecting to boreald..."))
    , m_catalogSummary(QStringLiteral("Catalog not loaded"))
    , m_powerMode(initialPowerMode)
    , m_coexistenceSummary(QStringLiteral("Coexistence not checked yet")) {
    connect(&m_serviceWatcher, &QDBusServiceWatcher::serviceRegistered,
            this, &BorealClient::onServiceRegistered);
    connect(&m_serviceWatcher, &QDBusServiceWatcher::serviceUnregistered,
            this, &BorealClient::onServiceUnregistered);

    QDBusConnection bus = QDBusConnection::sessionBus();
    if (bus.isConnected()) {
        bus.connect(
            QLatin1String(kBusName),
            QLatin1String(kBusPath),
            QLatin1String(kIfaceCatalog),
            QStringLiteral("CatalogUpdated"),
            this,
            SLOT(onCatalogUpdated(qulonglong)));

        bus.connect(
            QLatin1String(kBusName),
            QLatin1String(kBusPath),
            QLatin1String(kIfaceTransactions),
            QStringLiteral("StateChanged"),
            this,
            SLOT(onStateChanged(QDBusMessage)));

        reconnect();
    } else {
        markDisconnected(QStringLiteral(
            "Session D-Bus is unavailable. Ensure a desktop user session bus is active."));
    }
}

void BorealClient::setPowerMode(bool enabled) {
    if (m_powerMode == enabled) {
        return;
    }
    m_powerMode = enabled;
    emit powerModeChanged();
}

bool BorealClient::kirigamiAvailable() const {
#if defined(BOREAL_HAS_KIRIGAMI) && BOREAL_HAS_KIRIGAMI
    return true;
#else
    return false;
#endif
}

void BorealClient::reconnect() {
    clearError();
    if (!QDBusConnection::sessionBus().isConnected()) {
        markDisconnected(QStringLiteral(
            "Session D-Bus is unavailable. Ensure DBUS_SESSION_BUS_ADDRESS is set."));
        return;
    }

    fetchHostProfile();
    fetchCatalogStats();
    fetchCoexistenceStatus();
    refreshQueue();
    search(m_lastQuery, m_lastVerifiedOnly, m_lastFossOnly, m_lastCliOnly);
}

void BorealClient::fetchHostProfile() {
    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceCatalog),
        QStringLiteral("GetHostProfile"));

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isObject()) {
            setErrorBanner(QStringLiteral("Failed to parse HostProfile JSON from boreald."));
            return;
        }

        const QJsonObject obj = doc.object();
        const QString osName = obj.value(QStringLiteral("os_name")).toString(QStringLiteral("Fedora Linux"));
        const QString versionId = obj.value(QStringLiteral("version_id")).toString();
        const QString mode = hostModeLabel(obj.value(QStringLiteral("mode")).toString());
        const QString desktop = obj.value(QStringLiteral("desktop")).toString(QStringLiteral("Desktop"));
        const bool isWayland = obj.value(QStringLiteral("is_wayland")).toBool(true);
        const QString arch = obj.value(QStringLiteral("arch")).toString();

        QStringList parts;
        parts.append(versionId.isEmpty() ? osName : QStringLiteral("%1 %2").arg(osName, versionId));
        if (!mode.isEmpty()) {
            parts.append(mode);
        }
        parts.append(QStringLiteral("%1 (%2)").arg(
            desktop,
            isWayland ? QStringLiteral("Wayland") : QStringLiteral("X11")));
        if (!arch.isEmpty()) {
            parts.append(arch);
        }

        const QString summary = parts.join(QStringLiteral(" · "));
        if (m_hostSummary != summary) {
            m_hostSummary = summary;
            emit hostSummaryChanged();
        }
    });
}

void BorealClient::fetchCatalogStats() {
    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceCatalog),
        QStringLiteral("CatalogStats"));

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isObject()) {
            return;
        }

        const QJsonObject obj = doc.object();
        const qint64 appsCount = obj.value(QStringLiteral("apps_count")).toInteger(0);
        const qint64 packagesCount = obj.value(QStringLiteral("packages_count")).toInteger(0);
        const qint64 installedCount = obj.value(QStringLiteral("installed_apps_count")).toInteger(0);
        const QJsonValue genVal = obj.value(QStringLiteral("generation"));

        const QLocale loc;
        QString summary;
        if (appsCount == 0 && genVal.isNull()) {
            summary = QStringLiteral("Catalog empty — run Sync Catalog");
        } else {
            summary = QStringLiteral("%1 apps · %2 pkgs · %3 installed")
                          .arg(loc.toString(appsCount),
                               loc.toString(packagesCount),
                               loc.toString(installedCount));
            if (!genVal.isNull() && !genVal.isUndefined()) {
                summary.append(QStringLiteral(" · Gen #%1").arg(genVal.toInteger(0)));
            }
        }

        if (m_catalogSummary != summary) {
            m_catalogSummary = summary;
            emit catalogSummaryChanged();
        }
    });
}

void BorealClient::fetchCoexistenceStatus() {
    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceUpdates),
        QStringLiteral("GetCoexistenceStatus"));

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            return;
        }

        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isObject()) {
            return;
        }

        const QJsonObject obj = doc.object();
        const bool pkRisk = obj.value(QStringLiteral("packagekit_collision_risk")).toBool(false);
        const QJsonObject symlinkObj = obj.value(QStringLiteral("system_update_symlink")).toObject();
        const QString symlinkKind = symlinkObj.value(QStringLiteral("kind")).toString(QStringLiteral("none"));
        const bool discoverInstalled = obj.value(QStringLiteral("kde_discover_notifier_installed")).toBool(false);
        const bool discoverHidden = obj.value(QStringLiteral("kde_discover_notifier_hidden")).toBool(false);
        const bool gsInstalled = obj.value(QStringLiteral("gnome_software_unit_installed")).toBool(false);
        const bool gsMasked = obj.value(QStringLiteral("gnome_software_user_masked")).toBool(false);

        QStringList notes;
        if (pkRisk) {
            notes.append(QStringLiteral("PackageKit /system-update collision risk"));
        } else if (symlinkKind == QLatin1String("dnf5_offline")) {
            notes.append(QStringLiteral("/system-update -> dnf5 offline"));
        } else {
            notes.append(QStringLiteral("/system-update clear"));
        }
        if (discoverInstalled) {
            notes.append(discoverHidden
                ? QStringLiteral("Discover notifier hidden")
                : QStringLiteral("Discover notifier active"));
        }
        if (gsInstalled) {
            notes.append(gsMasked
                ? QStringLiteral("GNOME Software masked")
                : QStringLiteral("GNOME Software active"));
        }

        const QString summary = notes.join(QStringLiteral(" · "));
        if (m_coexistenceSummary != summary || m_packagekitCollisionRisk != pkRisk) {
            m_coexistenceSummary = summary;
            m_packagekitCollisionRisk = pkRisk;
            emit coexistenceChanged();
        }
    });
}

void BorealClient::search(const QString &query, bool verifiedOnly, bool fossOnly, bool cliOnly) {
    m_lastQuery = query;
    m_lastVerifiedOnly = verifiedOnly;
    m_lastFossOnly = fossOnly;
    m_lastCliOnly = cliOnly;

    const quint64 generation = ++m_searchGeneration;

    QJsonObject filters;
    filters.insert(QStringLiteral("verified_only"), verifiedOnly);
    filters.insert(QStringLiteral("foss_only"), fossOnly);
    filters.insert(QStringLiteral("cli_only"), cliOnly);
    filters.insert(QStringLiteral("limit"), 80);

    const QString filtersJson = QString::fromUtf8(
        QJsonDocument(filters).toJson(QJsonDocument::Compact));

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceCatalog),
        QStringLiteral("Search"));
    msg << query << filtersJson;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this,
            [this, generation](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        // Drop stale out-of-order search responses cleanly.
        if (generation != m_searchGeneration) {
            return;
        }

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else if (reply.error().message().contains(QLatin1String("catalog database not initialized"))) {
                markConnected();
                m_searchResults.clear();
                setStatusMessage(QStringLiteral("Catalog is not built yet — click Sync Catalog to populate."));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isArray()) {
            setErrorBanner(QStringLiteral("Invalid Search JSON returned by boreald."));
            return;
        }

        const QJsonArray arr = doc.array();
        QVector<SearchHitItem> items;
        items.reserve(arr.size());

        for (const QJsonValue &v : arr) {
            if (!v.isObject()) {
                continue;
            }
            const QJsonObject obj = v.toObject();
            SearchHitItem item;
            item.appId = obj.value(QStringLiteral("app_id")).toInteger(0);
            item.canonicalId = obj.value(QStringLiteral("canonical_id")).toString();
            item.appKind = obj.value(QStringLiteral("app_kind")).toString();
            item.appKindLabel = appKindLabel(item.appKind);
            item.displayName = obj.value(QStringLiteral("display_name")).toString();
            if (item.displayName.isEmpty()) {
                item.displayName = item.canonicalId;
            }
            item.summary = obj.value(QStringLiteral("summary")).toString();
            item.trustTier = parseTrustTierRank(obj.value(QStringLiteral("trust_tier")));
            item.trustLabel = trustTierShortPill(item.trustTier);
            item.isVerified = obj.value(QStringLiteral("is_verified")).toBool(false);
            item.isFoss = obj.value(QStringLiteral("is_foss")).toBool(false);
            item.sourceMask = obj.value(QStringLiteral("source_mask")).toInteger(0);
            item.installedMask = obj.value(QStringLiteral("installed_mask")).toInteger(0);
            item.isInstalled = item.installedMask != 0;

            const QStringList sourceLabels = decodeSourceMaskLabels(item.sourceMask);
            item.sourceCount = static_cast<int>(sourceLabels.size());
            item.sourcesSummary = sourceLabels.isEmpty()
                ? QStringLiteral("Catalog")
                : sourceLabels.join(QStringLiteral(" · "));

            item.hasUpdate = obj.value(QStringLiteral("has_update")).toBool(false);
            item.hasSecurityUpdate = obj.value(QStringLiteral("has_security_update")).toBool(false);
            item.iconLocalPath = obj.value(QStringLiteral("icon_local_path")).toString();
            item.accentColor = obj.value(QStringLiteral("accent_color_hex")).toString();
            item.matchedBinary = obj.value(QStringLiteral("matched_binary")).toString();
            item.score = obj.value(QStringLiteral("score")).toDouble(0.0);

            const bool hasFlatpak = (item.sourceMask & (kSourceBitFlatpakFlathub | kSourceBitFlatpakFedoraOci | kSourceBitFlatpakOther)) != 0;
            item.confinementHint = hasFlatpak
                ? QStringLiteral("Sandboxed")
                : QStringLiteral("Host Package");

            const bool isCli = item.appKind == QLatin1String("cli_curated")
                || item.appKind == QLatin1String("cli_tool")
                || item.appKind == QLatin1String("console");
            item.displayFitHint = isCli ? QStringLiteral("CLI / Terminal") : QStringLiteral("Desktop");

            items.append(std::move(item));
        }

        m_searchResults.setItems(std::move(items));
    });
}

void BorealClient::loadAppDetail(const QString &canonicalId) {
    if (canonicalId.trimmed().isEmpty()) {
        return;
    }

    m_detailLoading = true;
    emit detailLoadingChanged();
    m_selectedPermissions.clear();
    emit selectedPermissionsChanged();

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceCatalog),
        QStringLiteral("GetApp"));
    msg << canonicalId;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this,
            [this, canonicalId](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();
        m_detailLoading = false;
        emit detailLoadingChanged();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isObject()) {
            setErrorBanner(QStringLiteral("Failed to parse GetApp JSON for %1.").arg(canonicalId));
            return;
        }

        const QJsonObject root = doc.object();
        const QJsonObject appObj = root.value(QStringLiteral("app")).toObject();
        const QJsonObject trustObj = root.value(QStringLiteral("trust")).toObject();

        QVariantMap detail;
        const QString canonId = appObj.value(QStringLiteral("canonical_id")).toString(canonicalId);
        detail.insert(QStringLiteral("canonicalId"), canonId);
        detail.insert(QStringLiteral("displayName"),
                      appObj.value(QStringLiteral("display_name")).toString(canonId));
        detail.insert(QStringLiteral("summary"), appObj.value(QStringLiteral("summary")).toString());
        detail.insert(QStringLiteral("descriptionMd"),
                      appObj.value(QStringLiteral("description_md")).toString());
        detail.insert(QStringLiteral("developerName"),
                      appObj.value(QStringLiteral("developer_name")).toString());
        detail.insert(QStringLiteral("homepageUrl"),
                      appObj.value(QStringLiteral("homepage_url")).toString());
        detail.insert(QStringLiteral("vcsUrl"),
                      appObj.value(QStringLiteral("vcs_url")).toString());
        detail.insert(QStringLiteral("licenseSpdx"),
                      appObj.value(QStringLiteral("license_spdx")).toString(QStringLiteral("Unspecified")));

        const QString kind = appObj.value(QStringLiteral("app_kind")).toString();
        detail.insert(QStringLiteral("appKind"), kind);
        detail.insert(QStringLiteral("appKindLabel"), appKindLabel(kind));
        detail.insert(QStringLiteral("isFoss"), appObj.value(QStringLiteral("is_foss")).toBool(false));
        detail.insert(QStringLiteral("isVerified"), appObj.value(QStringLiteral("is_verified")).toBool(false));
        detail.insert(QStringLiteral("verifyMethod"), appObj.value(QStringLiteral("verify_method")).toString());
        detail.insert(QStringLiteral("verifyDetail"), appObj.value(QStringLiteral("verify_detail")).toString());
        detail.insert(QStringLiteral("isInstalled"),
                      appObj.value(QStringLiteral("installed_mask")).toInteger(0) != 0);
        detail.insert(QStringLiteral("iconLocalPath"),
                      appObj.value(QStringLiteral("icon_local_path")).toString());
        detail.insert(QStringLiteral("accentColor"),
                      appObj.value(QStringLiteral("accent_color_hex")).toString());
        detail.insert(QStringLiteral("categories"),
                      jsonArrayToStringList(appObj.value(QStringLiteral("categories")).toArray()));

        const int trustTier = parseTrustTierRank(trustObj.value(QStringLiteral("provenance")));
        detail.insert(QStringLiteral("trustTier"), trustTier);
        detail.insert(QStringLiteral("trustLabel"), trustTierLabel(trustTier));
        detail.insert(QStringLiteral("provenanceReason"),
                      trustObj.value(QStringLiteral("provenance_reason")).toString());

        const QString confKey = trustObj.value(QStringLiteral("confinement")).toString();
        detail.insert(QStringLiteral("confinement"), confKey);
        detail.insert(QStringLiteral("confinementLabel"), confinementLabel(confKey));
        detail.insert(QStringLiteral("confinementHoles"),
                      jsonArrayToStringList(trustObj.value(QStringLiteral("confinement_holes")).toArray()));
        detail.insert(QStringLiteral("portals"),
                      jsonArrayToStringList(trustObj.value(QStringLiteral("portals")).toArray()));

        const QString wlKey = trustObj.value(QStringLiteral("wayland_fit")).toString();
        detail.insert(QStringLiteral("waylandFit"), wlKey);
        detail.insert(QStringLiteral("waylandFitLabel"), waylandFitLabel(wlKey));
        detail.insert(QStringLiteral("hasRootInstallScripts"),
                      trustObj.value(QStringLiteral("has_root_install_scripts")).toBool(false));

        QVariantList antiFeatures;
        const QJsonArray afArr = trustObj.value(QStringLiteral("anti_features")).toArray();
        for (const QJsonValue &v : afArr) {
            const QJsonObject af = v.toObject();
            QVariantMap m;
            m.insert(QStringLiteral("code"), af.value(QStringLiteral("code")).toString());
            m.insert(QStringLiteral("severity"), af.value(QStringLiteral("severity")).toString());
            m.insert(QStringLiteral("detail"), af.value(QStringLiteral("detail")).toString());
            m.insert(QStringLiteral("evidenceUrl"), af.value(QStringLiteral("evidence_url")).toString());
            antiFeatures.append(m);
        }
        detail.insert(QStringLiteral("antiFeatures"), antiFeatures);

        QVariantList packages;
        QString flatpakAppId;
        QString primaryBackend;
        QString primaryTarget;
        const QJsonArray pkgArr = root.value(QStringLiteral("packages")).toArray();
        for (const QJsonValue &v : pkgArr) {
            const QJsonObject p = v.toObject();
            const QString sKind = p.value(QStringLiteral("source_kind")).toString();
            const QString pkgName = p.value(QStringLiteral("pkg_name")).toString();
            if (sKind == QLatin1String("flatpak") && flatpakAppId.isEmpty()) {
                flatpakAppId = pkgName;
            }
            if (primaryBackend.isEmpty()) {
                primaryBackend = (sKind == QLatin1String("flatpak"))
                    ? QStringLiteral("flatpak")
                    : QStringLiteral("dnf5");
                primaryTarget = pkgName;
            }

            QVariantMap m;
            m.insert(QStringLiteral("sourceKind"), sKind);
            m.insert(QStringLiteral("sourceLabel"), sourceKindLabel(sKind));
            m.insert(QStringLiteral("origin"), p.value(QStringLiteral("origin")).toString());
            m.insert(QStringLiteral("pkgName"), pkgName);
            m.insert(QStringLiteral("arch"), p.value(QStringLiteral("arch")).toString());
            m.insert(QStringLiteral("scope"), p.value(QStringLiteral("scope")).toString());
            m.insert(QStringLiteral("branch"), p.value(QStringLiteral("branch")).toString());
            m.insert(QStringLiteral("refString"), p.value(QStringLiteral("ref_string")).toString());
            m.insert(QStringLiteral("isInstalled"), p.value(QStringLiteral("is_installed")).toBool(false));
            m.insert(QStringLiteral("installedEvr"), p.value(QStringLiteral("installed_evr")).toString());
            m.insert(QStringLiteral("availableEvr"), p.value(QStringLiteral("available_evr")).toString());
            const qint64 dlBytes = p.value(QStringLiteral("download_bytes")).toInteger(0);
            m.insert(QStringLiteral("downloadSize"),
                     dlBytes > 0 ? formatByteSize(static_cast<quint64>(dlBytes)) : QString());
            m.insert(QStringLiteral("flatpakRuntime"), p.value(QStringLiteral("flatpak_runtime")).toString());
            packages.append(m);
        }
        detail.insert(QStringLiteral("packages"), packages);
        detail.insert(QStringLiteral("hasFlatpakPackage"), !flatpakAppId.isEmpty());
        detail.insert(QStringLiteral("flatpakAppId"), flatpakAppId);
        detail.insert(QStringLiteral("primaryBackend"), primaryBackend);
        detail.insert(QStringLiteral("primaryTarget"), primaryTarget);

        QVariantList binaries;
        const QJsonArray binArr = root.value(QStringLiteral("binaries")).toArray();
        for (const QJsonValue &v : binArr) {
            const QJsonObject b = v.toObject();
            QVariantMap m;
            m.insert(QStringLiteral("binName"), b.value(QStringLiteral("bin_name")).toString());
            m.insert(QStringLiteral("fullPath"), b.value(QStringLiteral("full_path")).toString());
            m.insert(QStringLiteral("isPrimary"), b.value(QStringLiteral("is_primary")).toBool(false));
            binaries.append(m);
        }
        detail.insert(QStringLiteral("binaries"), binaries);

        QVariantList permissions;
        const QJsonArray permArr = root.value(QStringLiteral("permissions")).toArray();
        for (const QJsonValue &v : permArr) {
            const QJsonObject p = v.toObject();
            QVariantMap m;
            m.insert(QStringLiteral("category"), p.value(QStringLiteral("perm_category")).toString());
            m.insert(QStringLiteral("target"), p.value(QStringLiteral("perm_target")).toString());
            m.insert(QStringLiteral("accessMode"), p.value(QStringLiteral("access_mode")).toString());
            m.insert(QStringLiteral("riskTier"), p.value(QStringLiteral("risk_tier")).toString());
            m.insert(QStringLiteral("isOverridden"), p.value(QStringLiteral("is_overridden")).toBool(false));
            m.insert(QStringLiteral("source"), p.value(QStringLiteral("source")).toString());
            permissions.append(m);
        }
        detail.insert(QStringLiteral("permissions"), permissions);

        m_selectedApp = std::move(detail);
        emit selectedAppChanged();
        emit appDetailReady(canonId);

        if (!flatpakAppId.isEmpty()) {
            loadPermissions(flatpakAppId);
        }
    });
}

void BorealClient::refreshUpdates() {
    fetchCoexistenceStatus();

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceUpdates),
        QStringLiteral("GetUpdatePlan"));

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kUpdatesTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isObject()) {
            setErrorBanner(QStringLiteral("Failed to parse TwoLanePlan JSON from boreald."));
            return;
        }

        const QJsonObject obj = doc.object();
        const QJsonArray lane1Arr = obj.value(QStringLiteral("lane1_live")).toArray();
        const QJsonArray lane2Arr = obj.value(QStringLiteral("lane2_offline_reboot")).toArray();

        QVector<UpdateListItem> allItems;
        allItems.reserve(lane1Arr.size() + lane2Arr.size());

        for (const QJsonValue &v : lane1Arr) {
            if (v.isObject()) {
                allItems.append(parseUpdateItem(v.toObject(), QStringLiteral("lane1_live"), false));
            }
        }
        for (const QJsonValue &v : lane2Arr) {
            if (v.isObject()) {
                allItems.append(parseUpdateItem(v.toObject(), QStringLiteral("lane2_offline_reboot"), true));
            }
        }

        m_lane1Count = static_cast<int>(lane1Arr.size());
        m_lane2Count = static_cast<int>(lane2Arr.size());

        const QString rpmLane = obj.value(QStringLiteral("rpm_lane")).toString();
        if (rpmLane == QLatin1String("lane1_live")) {
            m_rpmLaneLabel = QStringLiteral("RPM batch assigned to Lane 1 (Live)");
        } else if (rpmLane == QLatin1String("lane2_offline_reboot")) {
            m_rpmLaneLabel = QStringLiteral("RPM batch assigned atomically to Lane 2 (Offline Reboot)");
        } else {
            m_rpmLaneLabel = QStringLiteral("No pending RPM updates");
        }

        m_rpmRebootReasons = jsonArrayToStringList(
            obj.value(QStringLiteral("rpm_reboot_reasons")).toArray());
        m_stagedOfflinePending = obj.value(QStringLiteral("staged_offline_pending")).toBool(false);
        m_invalidationWarning = obj.value(QStringLiteral("invalidation_warning")).toString();
        m_tpm2LuksAdvisory = obj.value(QStringLiteral("tpm2_luks_advisory")).toBool(false);

        m_updates.setItems(std::move(allItems));
        emit updatesMetadataChanged();
        setStatusMessage(QStringLiteral("Update plan refreshed: %1 live, %2 offline reboot.")
                             .arg(m_lane1Count)
                             .arg(m_lane2Count));
    });
}

void BorealClient::refreshQueue() {
    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceTransactions),
        QStringLiteral("ListQueue"));

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isArray()) {
            return;
        }

        const QJsonArray arr = doc.array();
        QVector<QueueTxItem> items;
        items.reserve(arr.size());
        int activeCount = 0;

        for (const QJsonValue &v : arr) {
            if (!v.isObject()) {
                continue;
            }
            const QJsonObject obj = v.toObject();
            QueueTxItem tx;
            tx.txId = obj.value(QStringLiteral("tx_id")).toString();
            tx.createdAt = obj.value(QStringLiteral("created_at")).toInteger(0);
            tx.updatedAt = obj.value(QStringLiteral("updated_at")).toInteger(0);
            tx.state = obj.value(QStringLiteral("state")).toString();
            tx.stateLabel = txStateLabel(tx.state);
            tx.phaseCancellable = obj.value(QStringLiteral("phase_cancellable")).toBool(false);
            tx.isTerminal = isTerminalTxState(tx.state);
            tx.backend = obj.value(QStringLiteral("backend")).toString();
            tx.operation = obj.value(QStringLiteral("operation")).toString();
            tx.scope = obj.value(QStringLiteral("scope")).toString();
            tx.lane = obj.value(QStringLiteral("lane")).toString();
            tx.laneLabel = (tx.lane == QLatin1String("lane2_offline_reboot"))
                ? QStringLiteral("Lane 2 · Offline")
                : QStringLiteral("Lane 1 · Live");
            tx.targetsSummary = summarizeTargetsJson(
                obj.value(QStringLiteral("targets_json")).toString());
            tx.progressPct = obj.value(QStringLiteral("progress_pct")).toDouble(0.0);
            tx.bytesDone = obj.value(QStringLiteral("bytes_done")).toInteger(0);
            tx.bytesTotal = obj.value(QStringLiteral("bytes_total")).toInteger(0);
            if (tx.bytesTotal > 0) {
                tx.transferProgressText = QStringLiteral("%1 / %2")
                    .arg(formatByteSize(static_cast<quint64>(qMax<qint64>(0, tx.bytesDone))),
                         formatByteSize(static_cast<quint64>(tx.bytesTotal)));
            } else if (tx.progressPct > 0.0) {
                tx.transferProgressText = QStringLiteral("%1%").arg(
                    QString::number(tx.progressPct, 'f', 0));
            }
            tx.errorCode = obj.value(QStringLiteral("error_code")).toString();
            tx.errorDetail = obj.value(QStringLiteral("error_detail")).toString();

            if (!tx.isTerminal) {
                ++activeCount;
            }
            items.append(std::move(tx));
        }

        m_queue.setItems(std::move(items));
        if (m_activeQueueCount != activeCount) {
            m_activeQueueCount = activeCount;
            emit activeQueueCountChanged();
        }
    });
}

void BorealClient::triggerSync(bool force) {
    setStatusMessage(force
        ? QStringLiteral("Running full forced catalog sync via boreald...")
        : QStringLiteral("Syncing software catalog via boreald..."));

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceCatalog),
        QStringLiteral("TriggerSync"));
    msg << force;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kSyncTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error == QJsonParseError::NoError && doc.isObject()) {
            const QJsonObject obj = doc.object();
            const bool skipped = obj.value(QStringLiteral("skipped_unchanged")).toBool(false);
            const qint64 gen = obj.value(QStringLiteral("generation")).toInteger(0);
            const qint64 apps = obj.value(QStringLiteral("apps_inserted")).toInteger(0);
            if (skipped) {
                setStatusMessage(QStringLiteral("Catalog already up to date (zero-wake preflight)."));
            } else {
                setStatusMessage(QStringLiteral("Catalog synced: Gen #%1 (%2 apps).")
                                     .arg(gen)
                                     .arg(apps));
            }
        } else {
            setStatusMessage(QStringLiteral("Catalog sync completed."));
        }

        fetchCatalogStats();
        search(m_lastQuery, m_lastVerifiedOnly, m_lastFossOnly, m_lastCliOnly);
    });
}

void BorealClient::enqueuePlan(const QString &backend, const QString &op, const QString &targetsJson) {
    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceTransactions),
        QStringLiteral("EnqueuePlan"));
    msg << backend << op << targetsJson;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this,
            [this, backend, op](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        setStatusMessage(QStringLiteral("Queued %1 (%2) — tx %3")
                             .arg(op, backend, reply.value().left(8)));
        refreshQueue();
    });
}

void BorealClient::cancelTransaction(const QString &txId) {
    if (txId.trimmed().isEmpty()) {
        return;
    }

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfaceTransactions),
        QStringLiteral("CancelTx"));
    msg << txId;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<bool, QString> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        const bool ok = reply.argumentAt<0>();
        const QString reason = reply.argumentAt<1>();
        if (ok) {
            setStatusMessage(reason);
        } else {
            setErrorBanner(reason);
        }
        refreshQueue();
    });
}

void BorealClient::loadPermissions(const QString &appId) {
    if (appId.trimmed().isEmpty()) {
        return;
    }

    m_permissionsLoading = true;
    emit permissionsLoadingChanged();

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfacePermissions),
        QStringLiteral("GetFlatpakOverrides"));
    msg << appId;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this,
            [this, appId](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();
        m_permissionsLoading = false;
        emit permissionsLoadingChanged();

        QDBusPendingReply<QString> reply = *w;
        if (reply.isError()) {
            QVariantMap fallback;
            fallback.insert(QStringLiteral("appId"), appId);
            fallback.insert(QStringLiteral("loaded"), false);
            fallback.insert(QStringLiteral("error"), reply.error().message());
            m_selectedPermissions = std::move(fallback);
            emit selectedPermissionsChanged();
            return;
        }

        markConnected();
        QJsonParseError err {};
        const QJsonDocument doc = QJsonDocument::fromJson(reply.value().toUtf8(), &err);
        if (err.error != QJsonParseError::NoError || !doc.isObject()) {
            return;
        }

        const QJsonObject obj = doc.object();
        const QJsonObject effObj = obj.value(QStringLiteral("effective")).toObject();

        QVariantMap perms;
        perms.insert(QStringLiteral("appId"), obj.value(QStringLiteral("app_id")).toString(appId));
        perms.insert(QStringLiteral("loaded"), true);
        perms.insert(QStringLiteral("error"), QString());
        perms.insert(QStringLiteral("scope"), obj.value(QStringLiteral("scope")).toString());
        perms.insert(QStringLiteral("hasSystemOverride"),
                     obj.value(QStringLiteral("has_system_override")).toBool(false));
        perms.insert(QStringLiteral("hasUserOverride"),
                     obj.value(QStringLiteral("has_user_override")).toBool(false));

        const QString confKey = obj.value(QStringLiteral("confinement")).toString();
        perms.insert(QStringLiteral("confinement"), confKey);
        perms.insert(QStringLiteral("confinementLabel"), confinementLabel(confKey));
        perms.insert(QStringLiteral("confinementHoles"),
                     jsonArrayToStringList(obj.value(QStringLiteral("confinement_holes")).toArray()));

        perms.insert(QStringLiteral("effectiveFilesystems"),
                     jsonArrayToStringList(effObj.value(QStringLiteral("filesystems")).toArray()));
        perms.insert(QStringLiteral("effectiveSockets"),
                     jsonArrayToStringList(effObj.value(QStringLiteral("sockets")).toArray()));
        perms.insert(QStringLiteral("effectiveDevices"),
                     jsonArrayToStringList(effObj.value(QStringLiteral("devices")).toArray()));
        perms.insert(QStringLiteral("effectiveShared"),
                     jsonArrayToStringList(effObj.value(QStringLiteral("shared")).toArray()));

        QVariantList entries;
        const QJsonArray arr = obj.value(QStringLiteral("entries")).toArray();
        for (const QJsonValue &v : arr) {
            const QJsonObject e = v.toObject();
            QVariantMap m;
            m.insert(QStringLiteral("category"), e.value(QStringLiteral("perm_category")).toString());
            m.insert(QStringLiteral("target"), e.value(QStringLiteral("perm_target")).toString());
            m.insert(QStringLiteral("accessMode"), e.value(QStringLiteral("access_mode")).toString());
            m.insert(QStringLiteral("riskTier"), e.value(QStringLiteral("risk_tier")).toString());
            m.insert(QStringLiteral("isOverridden"), e.value(QStringLiteral("is_overridden")).toBool(false));
            m.insert(QStringLiteral("source"), e.value(QStringLiteral("source")).toString());
            entries.append(m);
        }
        perms.insert(QStringLiteral("entries"), entries);

        m_selectedPermissions = std::move(perms);
        emit selectedPermissionsChanged();
    });
}

void BorealClient::resetPermissions(const QString &appId) {
    if (appId.trimmed().isEmpty()) {
        return;
    }

    beginCall();
    QDBusMessage msg = QDBusMessage::createMethodCall(
        QLatin1String(kBusName),
        QLatin1String(kBusPath),
        QLatin1String(kIfacePermissions),
        QStringLiteral("ResetFlatpakOverrides"));
    msg << appId;

    QDBusPendingCall pending = QDBusConnection::sessionBus().asyncCall(msg, kDefaultTimeoutMs);
    auto *watcher = new QDBusPendingCallWatcher(pending, this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this,
            [this, appId](QDBusPendingCallWatcher *w) {
        w->deleteLater();
        endCall();

        QDBusPendingReply<bool> reply = *w;
        if (reply.isError()) {
            if (isConnectionLossError(reply.error())) {
                markDisconnected(formatDbusFailure(reply.error()));
            } else {
                setErrorBanner(formatDbusFailure(reply.error()));
            }
            return;
        }

        markConnected();
        if (reply.value()) {
            setStatusMessage(QStringLiteral("Reset Flatpak user overrides for %1.").arg(appId));
        } else {
            setStatusMessage(QStringLiteral("No user overrides were present for %1.").arg(appId));
        }
        loadPermissions(appId);
    });
}

void BorealClient::clearError() {
    setErrorBanner(QString());
}

void BorealClient::clearStatus() {
    setStatusMessage(QString());
}

void BorealClient::onCatalogUpdated(qulonglong generation) {
    markConnected();
    setStatusMessage(QStringLiteral("Catalog updated to generation #%1.").arg(generation));
    fetchCatalogStats();
    search(m_lastQuery, m_lastVerifiedOnly, m_lastFossOnly, m_lastCliOnly);
}

void BorealClient::onStateChanged(const QDBusMessage &message) {
    Q_UNUSED(message);
    markConnected();
    refreshQueue();
}

void BorealClient::onServiceRegistered(const QString &serviceName) {
    Q_UNUSED(serviceName);
    reconnect();
}

void BorealClient::onServiceUnregistered(const QString &serviceName) {
    Q_UNUSED(serviceName);
    if (m_connected) {
        m_connected = false;
        emit connectedChanged();
    }
    setStatusMessage(QStringLiteral(
        "boreald exited cleanly on idle (45s). Click Reconnect or search to re-activate."));
}

void BorealClient::beginCall() {
    const bool wasBusy = busy();
    ++m_inFlightCalls;
    if (!wasBusy) {
        emit busyChanged();
    }
}

void BorealClient::endCall() {
    if (m_inFlightCalls > 0) {
        --m_inFlightCalls;
        if (m_inFlightCalls == 0) {
            emit busyChanged();
        }
    }
}

void BorealClient::markConnected() {
    if (!m_connected) {
        m_connected = true;
        emit connectedChanged();
    }
    if (!m_errorBanner.isEmpty()) {
        clearError();
    }
}

void BorealClient::markDisconnected(const QString &detail) {
    if (m_connected) {
        m_connected = false;
        emit connectedChanged();
    }
    if (m_hostSummary == QLatin1String("Connecting to boreald...")) {
        m_hostSummary = QStringLiteral("Disconnected from boreald");
        emit hostSummaryChanged();
    }
    setErrorBanner(detail);
}

void BorealClient::setErrorBanner(const QString &message) {
    if (m_errorBanner == message) {
        return;
    }
    m_errorBanner = message;
    emit errorBannerChanged();
}

void BorealClient::setStatusMessage(const QString &message) {
    if (m_statusMessage == message) {
        return;
    }
    m_statusMessage = message;
    emit statusMessageChanged();
}

} // namespace boreal
