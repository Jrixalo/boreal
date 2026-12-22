// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ApplicationWindow {
    id: root

    required property var client

    property int currentPage: 0 // 0 = Explore, 1 = Updates
    property bool queueExpanded: false

    visible: true
    width: 1240
    height: 800
    minimumWidth: 960
    minimumHeight: 620
    title: client.powerMode ? "Boreal — App & Program Store (Power Mode)" : "Boreal — App & Program Store"
    color: pal.window

    SystemPalette {
        id: pal
        colorGroup: SystemPalette.Active
    }

    SystemPalette {
        id: disabledPal
        colorGroup: SystemPalette.Disabled
    }

    // Global keyboard shortcuts matching Boreal UX conventions
    Shortcut {
        sequences: ["Ctrl+Shift+D"]
        onActivated: root.client.powerMode = !root.client.powerMode
    }

    Shortcut {
        sequences: ["Alt+1"]
        onActivated: root.currentPage = 0
    }

    Shortcut {
        sequences: ["Alt+2"]
        onActivated: {
            root.currentPage = 1
            if (root.client.updates.count === 0 && root.client.connected) {
                root.client.refreshUpdates()
            }
        }
    }

    Shortcut {
        sequences: ["Alt+3"]
        onActivated: {
            root.queueExpanded = !root.queueExpanded
            if (root.queueExpanded) {
                root.client.refreshQueue()
            }
        }
    }

    Shortcut {
        sequences: ["Ctrl+F"]
        onActivated: {
            root.currentPage = 0
            explorePage.focusSearch()
        }
    }

    Shortcut {
        sequences: ["F5", "Ctrl+R"]
        onActivated: {
            if (root.currentPage === 0) {
                root.client.reconnect()
            } else {
                root.client.refreshUpdates()
            }
        }
    }

    Connections {
        target: root.client
        function onAppDetailReady(canonicalId) {
            if (canonicalId.length > 0 && !detailSheet.opened) {
                detailSheet.open()
            }
        }
    }

    function openAppDetail(canonicalId) {
        if (!canonicalId || canonicalId.length === 0) {
            return
        }
        root.client.loadAppDetail(canonicalId)
        detailSheet.open()
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        // ====================================================================
        // Left KDE Breeze Navigation Rail
        // ====================================================================
        Rectangle {
            Layout.preferredWidth: 244
            Layout.fillHeight: true
            color: pal.alternateBase

            Rectangle {
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: parent.right
                width: 1
                color: Qt.alpha(pal.mid, 0.55)
            }

            ColumnLayout {
                anchors.fill: parent
                anchors.margins: 14
                spacing: 12

                // Brand & D-Bus Session Status Header
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 6

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10

                        Rectangle {
                            Layout.preferredWidth: 34
                            Layout.preferredHeight: 34
                            radius: 9
                            color: pal.highlight

                            Label {
                                anchors.centerIn: parent
                                text: "B"
                                font.bold: true
                                font.pixelSize: 18
                                color: pal.highlightedText
                            }
                        }

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 1

                            Label {
                                text: "Boreal"
                                font.bold: true
                                font.pixelSize: 16
                                color: pal.windowText
                            }

                            RowLayout {
                                spacing: 5

                                Rectangle {
                                    Layout.preferredWidth: 8
                                    Layout.preferredHeight: 8
                                    radius: 4
                                    color: root.client.connected ? "#27ae60" : "#e67e22"
                                }

                                Label {
                                    text: root.client.connected ? "dev.boreal.Store1" : "Disconnected"
                                    font.pixelSize: 11
                                    color: disabledPal.windowText
                                    elide: Text.ElideRight
                                    Layout.fillWidth: true
                                }
                            }
                        }

                        BusyIndicator {
                            running: root.client.busy
                            visible: root.client.busy
                            implicitWidth: 20
                            implicitHeight: 20
                        }
                    }

                    Rectangle {
                        Layout.fillWidth: true
                        implicitHeight: hostLabel.implicitHeight + 12
                        radius: 7
                        color: Qt.alpha(pal.window, 0.75)
                        border.width: 1
                        border.color: Qt.alpha(pal.mid, 0.4)

                        Label {
                            id: hostLabel
                            anchors.fill: parent
                            anchors.margins: 6
                            text: root.client.hostSummary
                            font.pixelSize: 11
                            color: pal.windowText
                            wrapMode: Text.Wrap
                        }
                    }
                }

                // Primary Navigation Destinations
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 4

                    // Explore
                    Button {
                        Layout.fillWidth: true
                        flat: root.currentPage !== 0
                        highlighted: root.currentPage === 0
                        onClicked: root.currentPage = 0

                        contentItem: RowLayout {
                            spacing: 8
                            Label {
                                text: "Explore"
                                font.bold: root.currentPage === 0
                                color: root.currentPage === 0 ? pal.highlightedText : pal.windowText
                                Layout.fillWidth: true
                            }
                            Label {
                                visible: root.client.searchResults.count > 0
                                text: String(root.client.searchResults.count)
                                font.pixelSize: 11
                                color: root.currentPage === 0 ? pal.highlightedText : disabledPal.windowText
                            }
                        }
                    }

                    // Updates
                    Button {
                        Layout.fillWidth: true
                        flat: root.currentPage !== 1
                        highlighted: root.currentPage === 1
                        onClicked: {
                            root.currentPage = 1
                            if (root.client.updates.count === 0 && root.client.connected) {
                                root.client.refreshUpdates()
                            }
                        }

                        contentItem: RowLayout {
                            spacing: 8
                            Label {
                                text: "Updates"
                                font.bold: root.currentPage === 1
                                color: root.currentPage === 1 ? pal.highlightedText : pal.windowText
                                Layout.fillWidth: true
                            }
                            Rectangle {
                                visible: (root.client.lane1Count + root.client.lane2Count) > 0
                                radius: 9
                                color: root.currentPage === 1 ? Qt.alpha(pal.highlightedText, 0.25) : pal.highlight
                                implicitWidth: updBadge.implicitWidth + 12
                                implicitHeight: 18

                                Label {
                                    id: updBadge
                                    anchors.centerIn: parent
                                    text: String(root.client.lane1Count + root.client.lane2Count)
                                    font.pixelSize: 11
                                    font.bold: true
                                    color: pal.highlightedText
                                }
                            }
                        }
                    }

                    // Activity Queue Drawer Toggle
                    Button {
                        Layout.fillWidth: true
                        flat: !root.queueExpanded
                        onClicked: {
                            root.queueExpanded = !root.queueExpanded
                            if (root.queueExpanded) {
                                root.client.refreshQueue()
                            }
                        }

                        contentItem: RowLayout {
                            spacing: 8
                            Label {
                                text: "Activity Queue"
                                color: pal.windowText
                                Layout.fillWidth: true
                            }
                            Rectangle {
                                visible: root.client.activeQueueCount > 0 || root.client.queue.count > 0
                                radius: 9
                                color: root.client.activeQueueCount > 0
                                    ? pal.highlight
                                    : Qt.alpha(pal.mid, 0.45)
                                implicitWidth: qBadge.implicitWidth + 12
                                implicitHeight: 18

                                Label {
                                    id: qBadge
                                    anchors.centerIn: parent
                                    text: root.client.activeQueueCount > 0
                                        ? String(root.client.activeQueueCount)
                                        : String(root.client.queue.count)
                                    font.pixelSize: 11
                                    font.bold: root.client.activeQueueCount > 0
                                    color: root.client.activeQueueCount > 0
                                        ? pal.highlightedText
                                        : pal.windowText
                                }
                            }
                        }
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 1
                    color: Qt.alpha(pal.mid, 0.4)
                }

                // Progressive Disclosure Power Mode Toggle
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: powerCol.implicitHeight + 16
                    radius: 8
                    color: root.client.powerMode
                        ? Qt.alpha(pal.highlight, 0.14)
                        : Qt.alpha(pal.window, 0.65)
                    border.width: 1
                    border.color: root.client.powerMode
                        ? Qt.alpha(pal.highlight, 0.6)
                        : Qt.alpha(pal.mid, 0.35)

                    ColumnLayout {
                        id: powerCol
                        anchors.fill: parent
                        anchors.margins: 8
                        spacing: 4

                        RowLayout {
                            Layout.fillWidth: true

                            Label {
                                text: "Power Mode"
                                font.bold: true
                                font.pixelSize: 13
                                color: pal.windowText
                                Layout.fillWidth: true
                            }

                            Switch {
                                checked: root.client.powerMode
                                onToggled: root.client.powerMode = checked
                            }
                        }

                        Label {
                            Layout.fillWidth: true
                            text: root.client.powerMode
                                ? "Showing canonical IDs, package EVRs, scopes, and force-sync controls."
                                : "Clean storefront view. Press Ctrl+Shift+D for full package inspection."
                            font.pixelSize: 11
                            color: disabledPal.windowText
                            wrapMode: Text.Wrap
                        }
                    }
                }

                Item {
                    Layout.fillHeight: true
                }

                // Catalog Telemetry & Sync Actions Footer
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 8

                    Label {
                        Layout.fillWidth: true
                        text: root.client.catalogSummary
                        font.pixelSize: 11
                        color: disabledPal.windowText
                        wrapMode: Text.Wrap
                    }

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 6

                        Button {
                            Layout.fillWidth: true
                            text: "Sync Catalog"
                            enabled: !root.client.busy
                            onClicked: root.client.triggerSync(false)
                        }

                        Button {
                            visible: root.client.powerMode
                            text: "Force"
                            enabled: !root.client.busy
                            onClicked: root.client.triggerSync(true)
                            ToolTip.visible: hovered
                            ToolTip.text: "Force full metadata rebuild via dev.boreal.Store1.Catalog.TriggerSync(true)"
                        }
                    }

                    Label {
                        Layout.fillWidth: true
                        visible: root.client.powerMode
                        text: root.client.kirigamiAvailable
                            ? "Qt6 QML · KF6Kirigami enabled · D-Bus only"
                            : "Qt6 QML · Breeze SystemPalette · D-Bus only"
                        font.pixelSize: 10
                        color: disabledPal.windowText
                        elide: Text.ElideRight
                    }
                }
            }
        }

        // ====================================================================
        // Main Content Column (Banners + Stacked Pages + Collapsible Queue)
        // ====================================================================
        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            spacing: 0

            // Graceful Disconnected / Error Banner with 1-click Reconnect
            Rectangle {
                Layout.fillWidth: true
                visible: !root.client.connected || root.client.errorBanner.length > 0
                implicitHeight: errRow.implicitHeight + 18
                color: !root.client.connected ? Qt.rgba(0.85, 0.48, 0.12, 0.18) : Qt.rgba(0.82, 0.22, 0.22, 0.16)

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    height: 1
                    color: !root.client.connected ? Qt.rgba(0.85, 0.48, 0.12, 0.45) : Qt.rgba(0.82, 0.22, 0.22, 0.45)
                }

                RowLayout {
                    id: errRow
                    anchors.fill: parent
                    anchors.margins: 10
                    spacing: 12

                    Label {
                        Layout.fillWidth: true
                        text: root.client.errorBanner.length > 0
                            ? root.client.errorBanner
                            : "boreald (dev.boreal.Store1) is currently offline or idle. Click Reconnect to wake the daemon."
                        color: pal.windowText
                        wrapMode: Text.Wrap
                        font.pixelSize: 13
                    }

                    Button {
                        text: "Reconnect to boreald"
                        highlighted: !root.client.connected
                        enabled: !root.client.busy
                        onClicked: root.client.reconnect()
                    }

                    Button {
                        visible: root.client.connected && root.client.errorBanner.length > 0
                        text: "Dismiss"
                        flat: true
                        onClicked: root.client.clearError()
                    }
                }
            }

            // Transient Status Feedback Strip
            Rectangle {
                Layout.fillWidth: true
                visible: root.client.statusMessage.length > 0 && root.client.errorBanner.length === 0
                implicitHeight: statusRow.implicitHeight + 12
                color: Qt.alpha(pal.highlight, 0.12)

                Rectangle {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    height: 1
                    color: Qt.alpha(pal.highlight, 0.3)
                }

                RowLayout {
                    id: statusRow
                    anchors.fill: parent
                    anchors.leftMargin: 14
                    anchors.rightMargin: 10
                    anchors.topMargin: 6
                    anchors.bottomMargin: 6
                    spacing: 10

                    Label {
                        Layout.fillWidth: true
                        text: root.client.statusMessage
                        font.pixelSize: 12
                        color: pal.windowText
                        elide: Text.ElideRight
                    }

                    ToolButton {
                        text: "✕"
                        onClicked: root.client.clearStatus()
                    }
                }
            }

            // Active View Stack
            StackLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                currentIndex: root.currentPage

                ExplorePage {
                    id: explorePage
                    client: root.client
                    onAppSelected: function(canonicalId) {
                        root.openAppDetail(canonicalId)
                    }
                }

                UpdatesPage {
                    id: updatesPage
                    client: root.client
                    onAppSelected: function(canonicalId) {
                        root.openAppDetail(canonicalId)
                    }
                }
            }

            // Collapsible Bottom Activity Queue Drawer
            QueueDrawer {
                id: queueDrawer
                Layout.fillWidth: true
                client: root.client
                expanded: root.queueExpanded
                onToggleRequested: {
                    root.queueExpanded = !root.queueExpanded
                    if (root.queueExpanded) {
                        root.client.refreshQueue()
                    }
                }
            }
        }
    }

    // Modal App Detail, 4-Pillar Trust, Sources & Flatpak Permissions Sheet
    DetailSheet {
        id: detailSheet
        client: root.client
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: Math.min(root.width - 64, 860)
        height: Math.min(root.height - 64, 680)
    }
}
