// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once

#include <QAbstractListModel>
#include <QDBusMessage>
#include <QDBusServiceWatcher>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

namespace boreal {

struct SearchHitItem {
    qint64 appId = 0;
    QString canonicalId;
    QString appKind;
    QString appKindLabel;
    QString displayName;
    QString summary;
    int trustTier = 5;
    QString trustLabel;
    bool isVerified = false;
    bool isFoss = false;
    qint64 sourceMask = 0;
    qint64 installedMask = 0;
    bool isInstalled = false;
    int sourceCount = 0;
    QString sourcesSummary;
    bool hasUpdate = false;
    bool hasSecurityUpdate = false;
    QString iconLocalPath;
    QString accentColor;
    QString matchedBinary;
    double score = 0.0;
    QString confinementHint;
    QString displayFitHint;
};

struct UpdateListItem {
    QString canonicalId;
    QString pkgName;
    QString arch;
    QString sourceKind;
    QString sourceLabel;
    QString origin;
    QString scope;
    QString installedEvr;
    QString availableEvr;
    quint64 downloadBytes = 0;
    QString downloadSizeText;
    bool isSecurity = false;
    QStringList advisoryIds;
    bool requiresReboot = false;
    QString summary;
    QString lane;
    bool isOfflineLane = false;
};

struct QueueTxItem {
    QString txId;
    qint64 createdAt = 0;
    qint64 updatedAt = 0;
    QString state;
    QString stateLabel;
    bool phaseCancellable = false;
    bool isTerminal = false;
    QString backend;
    QString operation;
    QString scope;
    QString lane;
    QString laneLabel;
    QString targetsSummary;
    double progressPct = 0.0;
    qint64 bytesDone = 0;
    qint64 bytesTotal = 0;
    QString transferProgressText;
    QString errorCode;
    QString errorDetail;
};

class SearchResultModel final : public QAbstractListModel {
    Q_OBJECT
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    enum Roles {
        CanonicalIdRole = Qt::UserRole + 1,
        DisplayNameRole,
        SummaryRole,
        AppKindRole,
        AppKindLabelRole,
        TrustTierRole,
        TrustLabelRole,
        IsVerifiedRole,
        IsFossRole,
        SourceMaskRole,
        InstalledMaskRole,
        IsInstalledRole,
        SourceCountRole,
        SourcesSummaryRole,
        HasUpdateRole,
        HasSecurityUpdateRole,
        IconLocalPathRole,
        AccentColorRole,
        MatchedBinaryRole,
        ScoreRole,
        ConfinementHintRole,
        DisplayFitHintRole
    };

    explicit SearchResultModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role = Qt::DisplayRole) const override;
    QHash<int, QByteArray> roleNames() const override;

    int count() const { return static_cast<int>(m_items.size()); }
    void setItems(QVector<SearchHitItem> items);
    void clear();

signals:
    void countChanged();

private:
    QVector<SearchHitItem> m_items;
};

class UpdateItemModel final : public QAbstractListModel {
    Q_OBJECT
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    enum Roles {
        CanonicalIdRole = Qt::UserRole + 1,
        PkgNameRole,
        ArchRole,
        SourceKindRole,
        SourceLabelRole,
        OriginRole,
        ScopeRole,
        InstalledEvrRole,
        AvailableEvrRole,
        DownloadBytesRole,
        DownloadSizeTextRole,
        IsSecurityRole,
        AdvisoryIdsRole,
        RequiresRebootRole,
        SummaryRole,
        LaneRole,
        IsOfflineLaneRole
    };

    explicit UpdateItemModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role = Qt::DisplayRole) const override;
    QHash<int, QByteArray> roleNames() const override;

    int count() const { return static_cast<int>(m_items.size()); }
    void setItems(QVector<UpdateListItem> items);
    void clear();

signals:
    void countChanged();

private:
    QVector<UpdateListItem> m_items;
};

class QueueModel final : public QAbstractListModel {
    Q_OBJECT
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    enum Roles {
        TxIdRole = Qt::UserRole + 1,
        StateRole,
        StateLabelRole,
        PhaseCancellableRole,
        IsTerminalRole,
        BackendRole,
        OperationRole,
        ScopeRole,
        LaneRole,
        LaneLabelRole,
        TargetsSummaryRole,
        ProgressPctRole,
        BytesDoneRole,
        BytesTotalRole,
        TransferProgressTextRole,
        ErrorCodeRole,
        ErrorDetailRole,
        UpdatedAtRole
    };

    explicit QueueModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role = Qt::DisplayRole) const override;
    QHash<int, QByteArray> roleNames() const override;

    int count() const { return static_cast<int>(m_items.size()); }
    void setItems(QVector<QueueTxItem> items);
    void clear();

signals:
    void countChanged();

private:
    QVector<QueueTxItem> m_items;
};

class BorealClient final : public QObject {
    Q_OBJECT

    Q_PROPERTY(QString hostSummary READ hostSummary NOTIFY hostSummaryChanged)
    Q_PROPERTY(QString catalogSummary READ catalogSummary NOTIFY catalogSummaryChanged)
    Q_PROPERTY(bool connected READ connected NOTIFY connectedChanged)
    Q_PROPERTY(bool powerMode READ powerMode WRITE setPowerMode NOTIFY powerModeChanged)
    Q_PROPERTY(bool busy READ busy NOTIFY busyChanged)
    Q_PROPERTY(QString errorBanner READ errorBanner NOTIFY errorBannerChanged)
    Q_PROPERTY(QString statusMessage READ statusMessage NOTIFY statusMessageChanged)
    Q_PROPERTY(SearchResultModel *searchResults READ searchResults CONSTANT)
    Q_PROPERTY(UpdateItemModel *updates READ updates CONSTANT)
    Q_PROPERTY(QueueModel *queue READ queue CONSTANT)

    Q_PROPERTY(QVariantMap selectedApp READ selectedApp NOTIFY selectedAppChanged)
    Q_PROPERTY(QVariantMap selectedPermissions READ selectedPermissions NOTIFY selectedPermissionsChanged)
    Q_PROPERTY(bool detailLoading READ detailLoading NOTIFY detailLoadingChanged)
    Q_PROPERTY(bool permissionsLoading READ permissionsLoading NOTIFY permissionsLoadingChanged)

    Q_PROPERTY(int lane1Count READ lane1Count NOTIFY updatesMetadataChanged)
    Q_PROPERTY(int lane2Count READ lane2Count NOTIFY updatesMetadataChanged)
    Q_PROPERTY(QString rpmLaneLabel READ rpmLaneLabel NOTIFY updatesMetadataChanged)
    Q_PROPERTY(QStringList rpmRebootReasons READ rpmRebootReasons NOTIFY updatesMetadataChanged)
    Q_PROPERTY(bool stagedOfflinePending READ stagedOfflinePending NOTIFY updatesMetadataChanged)
    Q_PROPERTY(QString invalidationWarning READ invalidationWarning NOTIFY updatesMetadataChanged)
    Q_PROPERTY(bool tpm2LuksAdvisory READ tpm2LuksAdvisory NOTIFY updatesMetadataChanged)
    Q_PROPERTY(QString coexistenceSummary READ coexistenceSummary NOTIFY coexistenceChanged)
    Q_PROPERTY(bool packagekitCollisionRisk READ packagekitCollisionRisk NOTIFY coexistenceChanged)
    Q_PROPERTY(int activeQueueCount READ activeQueueCount NOTIFY activeQueueCountChanged)
    Q_PROPERTY(bool kirigamiAvailable READ kirigamiAvailable CONSTANT)

public:
    explicit BorealClient(bool initialPowerMode = false, QObject *parent = nullptr);

    QString hostSummary() const { return m_hostSummary; }
    QString catalogSummary() const { return m_catalogSummary; }
    bool connected() const { return m_connected; }
    bool powerMode() const { return m_powerMode; }
    void setPowerMode(bool enabled);
    bool busy() const { return m_inFlightCalls > 0; }
    QString errorBanner() const { return m_errorBanner; }
    QString statusMessage() const { return m_statusMessage; }

    SearchResultModel *searchResults() { return &m_searchResults; }
    UpdateItemModel *updates() { return &m_updates; }
    QueueModel *queue() { return &m_queue; }

    QVariantMap selectedApp() const { return m_selectedApp; }
    QVariantMap selectedPermissions() const { return m_selectedPermissions; }
    bool detailLoading() const { return m_detailLoading; }
    bool permissionsLoading() const { return m_permissionsLoading; }

    int lane1Count() const { return m_lane1Count; }
    int lane2Count() const { return m_lane2Count; }
    QString rpmLaneLabel() const { return m_rpmLaneLabel; }
    QStringList rpmRebootReasons() const { return m_rpmRebootReasons; }
    bool stagedOfflinePending() const { return m_stagedOfflinePending; }
    QString invalidationWarning() const { return m_invalidationWarning; }
    bool tpm2LuksAdvisory() const { return m_tpm2LuksAdvisory; }
    QString coexistenceSummary() const { return m_coexistenceSummary; }
    bool packagekitCollisionRisk() const { return m_packagekitCollisionRisk; }
    int activeQueueCount() const { return m_activeQueueCount; }
    bool kirigamiAvailable() const;

    Q_INVOKABLE void reconnect();
    Q_INVOKABLE void search(const QString &query, bool verifiedOnly, bool fossOnly, bool cliOnly);
    Q_INVOKABLE void loadAppDetail(const QString &canonicalId);
    Q_INVOKABLE void refreshUpdates();
    Q_INVOKABLE void refreshQueue();
    Q_INVOKABLE void triggerSync(bool force);
    Q_INVOKABLE void enqueuePlan(const QString &backend, const QString &op, const QString &targetsJson);
    Q_INVOKABLE void cancelTransaction(const QString &txId);
    Q_INVOKABLE void loadPermissions(const QString &appId);
    Q_INVOKABLE void resetPermissions(const QString &appId);
    Q_INVOKABLE void clearError();
    Q_INVOKABLE void clearStatus();

signals:
    void hostSummaryChanged();
    void catalogSummaryChanged();
    void connectedChanged();
    void powerModeChanged();
    void busyChanged();
    void errorBannerChanged();
    void statusMessageChanged();
    void selectedAppChanged();
    void selectedPermissionsChanged();
    void detailLoadingChanged();
    void permissionsLoadingChanged();
    void updatesMetadataChanged();
    void coexistenceChanged();
    void activeQueueCountChanged();
    void appDetailReady(const QString &canonicalId);

private slots:
    void onCatalogUpdated(qulonglong generation);
    void onStateChanged(const QDBusMessage &message);
    void onServiceRegistered(const QString &serviceName);
    void onServiceUnregistered(const QString &serviceName);

private:
    void fetchHostProfile();
    void fetchCatalogStats();
    void fetchCoexistenceStatus();

    void beginCall();
    void endCall();
    void markConnected();
    void markDisconnected(const QString &detail);
    void setErrorBanner(const QString &message);
    void setStatusMessage(const QString &message);

    SearchResultModel m_searchResults;
    UpdateItemModel m_updates;
    QueueModel m_queue;
    QDBusServiceWatcher m_serviceWatcher;

    QString m_hostSummary;
    QString m_catalogSummary;
    bool m_connected = false;
    bool m_powerMode = false;
    int m_inFlightCalls = 0;
    QString m_errorBanner;
    QString m_statusMessage;

    QVariantMap m_selectedApp;
    QVariantMap m_selectedPermissions;
    bool m_detailLoading = false;
    bool m_permissionsLoading = false;

    int m_lane1Count = 0;
    int m_lane2Count = 0;
    QString m_rpmLaneLabel;
    QStringList m_rpmRebootReasons;
    bool m_stagedOfflinePending = false;
    QString m_invalidationWarning;
    bool m_tpm2LuksAdvisory = false;
    QString m_coexistenceSummary;
    bool m_packagekitCollisionRisk = false;
    int m_activeQueueCount = 0;

    quint64 m_searchGeneration = 0;
    QString m_lastQuery;
    bool m_lastVerifiedOnly = false;
    bool m_lastFossOnly = false;
    bool m_lastCliOnly = false;
};

} // namespace boreal
