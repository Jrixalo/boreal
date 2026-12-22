// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Item {
    id: root

    required property var client
    signal appSelected(string canonicalId)

    property bool filterVerified: false
    property bool filterFoss: false
    property bool filterCli: false

    SystemPalette {
        id: pal
        colorGroup: SystemPalette.Active
    }

    SystemPalette {
        id: disabledPal
        colorGroup: SystemPalette.Disabled
    }

    function focusSearch() {
        searchField.forceActiveFocus()
        searchField.selectAll()
    }

    function runSearchNow() {
        debounceTimer.stop()
        root.client.search(searchField.text, root.filterVerified, root.filterFoss, root.filterCli)
    }

    function tierBadgeColor(tier) {
        if (tier === 1) return "#1e8449"
        if (tier === 2) return "#2471a3"
        if (tier === 3) return "#7d6608"
        if (tier === 4) return "#ba4a00"
        return "#922b21"
    }

    Timer {
        id: debounceTimer
        interval: 160
        repeat: false
        onTriggered: root.client.search(
            searchField.text,
            root.filterVerified,
            root.filterFoss,
            root.filterCli)
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 18
        spacing: 14

        // Search Header + Filter Chips
        ColumnLayout {
            Layout.fillWidth: true
            spacing: 10

            RowLayout {
                Layout.fillWidth: true
                spacing: 10

                TextField {
                    id: searchField
                    Layout.fillWidth: true
                    placeholderText: "Search desktop apps, CLI tools, binaries (e.g. firefox, rg, obsidian)..."
                    selectByMouse: true
                    onTextChanged: debounceTimer.restart()
                    onAccepted: root.runSearchNow()

                    rightPadding: searchField.text.length > 0 ? 34 : 10

                    ToolButton {
                        anchors.right: parent.right
                        anchors.verticalCenter: parent.verticalCenter
                        visible: searchField.text.length > 0
                        text: "✕"
                        onClicked: {
                            searchField.text = ""
                            root.runSearchNow()
                        }
                    }
                }

                Button {
                    text: "Search"
                    highlighted: true
                    onClicked: root.runSearchNow()
                }
            }

            // Filter Chips Row
            RowLayout {
                Layout.fillWidth: true
                spacing: 8

                Label {
                    text: "Filters:"
                    font.pixelSize: 12
                    color: disabledPal.windowText
                }

                Button {
                    text: "Verified"
                    checkable: true
                    checked: root.filterVerified
                    highlighted: checked
                    onToggled: {
                        root.filterVerified = checked
                        root.runSearchNow()
                    }
                }

                Button {
                    text: "FOSS"
                    checkable: true
                    checked: root.filterFoss
                    highlighted: checked
                    onToggled: {
                        root.filterFoss = checked
                        root.runSearchNow()
                    }
                }

                Button {
                    text: "CLI Only"
                    checkable: true
                    checked: root.filterCli
                    highlighted: checked
                    onToggled: {
                        root.filterCli = checked
                        root.runSearchNow()
                    }
                }

                Button {
                    visible: root.filterVerified || root.filterFoss || root.filterCli || searchField.text.length > 0
                    text: "Reset"
                    flat: true
                    onClicked: {
                        searchField.text = ""
                        root.filterVerified = false
                        root.filterFoss = false
                        root.filterCli = false
                        root.runSearchNow()
                    }
                }

                Item {
                    Layout.fillWidth: true
                }

                Label {
                    text: root.client.searchResults.count === 1
                        ? "1 result"
                        : String(root.client.searchResults.count) + " results"
                    font.pixelSize: 12
                    color: disabledPal.windowText
                }
            }
        }

        // Responsive Deduplicated App Card Grid
        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true

            GridView {
                id: resultsGrid
                anchors.fill: parent
                visible: root.client.searchResults.count > 0
                clip: true

                readonly property int columns: Math.max(1, Math.floor(width / 340))
                cellWidth: Math.floor(width / columns)
                cellHeight: root.client.powerMode ? 174 : 154
                model: root.client.searchResults

                ScrollBar.vertical: ScrollBar {
                    policy: ScrollBar.AsNeeded
                }

                delegate: Item {
                    id: cardWrapper

                    required property string canonicalId
                    required property string displayName
                    required property string summary
                    required property string appKindLabel
                    required property int trustTier
                    required property string trustLabel
                    required property bool isVerified
                    required property bool isFoss
                    required property bool isInstalled
                    required property int sourceCount
                    required property string sourcesSummary
                    required property bool hasUpdate
                    required property bool hasSecurityUpdate
                    required property string iconLocalPath
                    required property string accentColor
                    required property string matchedBinary
                    required property double score
                    required property string confinementHint
                    required property string displayFitHint

                    width: resultsGrid.cellWidth
                    height: resultsGrid.cellHeight

                    Rectangle {
                        id: cardRect
                        anchors.fill: parent
                        anchors.margins: 6
                        radius: 10
                        color: cardArea.containsMouse ? pal.alternateBase : pal.base
                        border.width: 1
                        border.color: cardArea.containsMouse
                            ? pal.highlight
                            : Qt.alpha(pal.mid, 0.45)

                        MouseArea {
                            id: cardArea
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.appSelected(cardWrapper.canonicalId)
                        }

                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: 12
                            spacing: 8

                            // Top Row: Icon + Name + Status Badges
                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 10

                                Rectangle {
                                    Layout.preferredWidth: 40
                                    Layout.preferredHeight: 40
                                    radius: 9
                                    color: cardWrapper.accentColor.length > 0
                                        ? Qt.alpha(cardWrapper.accentColor, 0.22)
                                        : Qt.alpha(pal.highlight, 0.18)
                                    border.width: 1
                                    border.color: cardWrapper.accentColor.length > 0
                                        ? Qt.alpha(cardWrapper.accentColor, 0.5)
                                        : Qt.alpha(pal.highlight, 0.35)

                                    Image {
                                        id: appIcon
                                        anchors.fill: parent
                                        anchors.margins: 4
                                        fillMode: Image.PreserveAspectFit
                                        smooth: true
                                        asynchronous: true
                                        source: cardWrapper.iconLocalPath.length > 0
                                            ? "file://" + cardWrapper.iconLocalPath
                                            : ""
                                        visible: status === Image.Ready
                                    }

                                    Label {
                                        anchors.centerIn: parent
                                        visible: !appIcon.visible
                                        text: cardWrapper.displayName.length > 0
                                            ? cardWrapper.displayName.charAt(0).toUpperCase()
                                            : "?"
                                        font.bold: true
                                        font.pixelSize: 17
                                        color: pal.windowText
                                    }
                                }

                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 2

                                    RowLayout {
                                        Layout.fillWidth: true
                                        spacing: 6

                                        Label {
                                            text: cardWrapper.displayName
                                            font.bold: true
                                            font.pixelSize: 14
                                            color: pal.text
                                            elide: Text.ElideRight
                                            Layout.fillWidth: true
                                        }

                                        Rectangle {
                                            visible: cardWrapper.matchedBinary.length > 0
                                            radius: 4
                                            color: Qt.alpha(pal.highlight, 0.18)
                                            implicitWidth: binLbl.implicitWidth + 10
                                            implicitHeight: 18

                                            Label {
                                                id: binLbl
                                                anchors.centerIn: parent
                                                text: "$ " + cardWrapper.matchedBinary
                                                font.family: "monospace"
                                                font.pixelSize: 10
                                                color: pal.windowText
                                            }
                                        }

                                        Rectangle {
                                            visible: cardWrapper.hasSecurityUpdate || cardWrapper.hasUpdate || cardWrapper.isInstalled
                                            radius: 4
                                            color: cardWrapper.hasSecurityUpdate
                                                ? "#c0392b"
                                                : (cardWrapper.hasUpdate ? "#d68910" : Qt.alpha("#27ae60", 0.22))
                                            implicitWidth: stLbl.implicitWidth + 10
                                            implicitHeight: 18

                                            Label {
                                                id: stLbl
                                                anchors.centerIn: parent
                                                text: cardWrapper.hasSecurityUpdate
                                                    ? "Security"
                                                    : (cardWrapper.hasUpdate ? "Update" : "Installed")
                                                font.pixelSize: 10
                                                font.bold: true
                                                color: (cardWrapper.hasSecurityUpdate || cardWrapper.hasUpdate)
                                                    ? "#ffffff"
                                                    : "#1e8449"
                                            }
                                        }
                                    }

                                    Label {
                                        Layout.fillWidth: true
                                        text: cardWrapper.sourcesSummary
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                        elide: Text.ElideRight
                                    }
                                }
                            }

                            // Summary Line
                            Label {
                                Layout.fillWidth: true
                                Layout.fillHeight: true
                                text: cardWrapper.summary.length > 0
                                    ? cardWrapper.summary
                                    : "No description provided in catalog metadata."
                                font.pixelSize: 12
                                color: pal.text
                                wrapMode: Text.Wrap
                                maximumLineCount: 2
                                elide: Text.ElideRight
                            }

                            // 4-Pillar Trust Pills Row
                            Flow {
                                Layout.fillWidth: true
                                spacing: 5

                                // Pillar 1: Provenance Tier
                                Rectangle {
                                    radius: 5
                                    color: Qt.alpha(root.tierBadgeColor(cardWrapper.trustTier), 0.18)
                                    border.width: 1
                                    border.color: Qt.alpha(root.tierBadgeColor(cardWrapper.trustTier), 0.5)
                                    implicitWidth: p1.implicitWidth + 10
                                    implicitHeight: 20

                                    Label {
                                        id: p1
                                        anchors.centerIn: parent
                                        text: cardWrapper.trustLabel
                                        font.pixelSize: 10
                                        font.bold: true
                                        color: pal.windowText
                                    }
                                }

                                // Pillar 2: Confinement
                                Rectangle {
                                    radius: 5
                                    color: Qt.alpha(pal.mid, 0.22)
                                    implicitWidth: p2.implicitWidth + 10
                                    implicitHeight: 20

                                    Label {
                                        id: p2
                                        anchors.centerIn: parent
                                        text: cardWrapper.confinementHint
                                        font.pixelSize: 10
                                        color: pal.windowText
                                    }
                                }

                                // Pillar 3: License / Verification
                                Rectangle {
                                    radius: 5
                                    color: cardWrapper.isFoss
                                        ? Qt.alpha("#27ae60", 0.16)
                                        : Qt.alpha("#8e44ad", 0.16)
                                    implicitWidth: p3.implicitWidth + 10
                                    implicitHeight: 20

                                    Label {
                                        id: p3
                                        anchors.centerIn: parent
                                        text: cardWrapper.isFoss
                                            ? (cardWrapper.isVerified ? "FOSS · Verified" : "FOSS")
                                            : (cardWrapper.isVerified ? "Proprietary · Verified" : "Proprietary")
                                        font.pixelSize: 10
                                        color: pal.windowText
                                    }
                                }

                                // Pillar 4: Form Factor / Fit
                                Rectangle {
                                    radius: 5
                                    color: Qt.alpha(pal.mid, 0.18)
                                    implicitWidth: p4.implicitWidth + 10
                                    implicitHeight: 20

                                    Label {
                                        id: p4
                                        anchors.centerIn: parent
                                        text: cardWrapper.displayFitHint
                                        font.pixelSize: 10
                                        color: pal.windowText
                                    }
                                }
                            }

                            // Power-Mode Metadata Line
                            RowLayout {
                                visible: root.client.powerMode
                                Layout.fillWidth: true
                                spacing: 8

                                Label {
                                    Layout.fillWidth: true
                                    text: cardWrapper.canonicalId
                                    font.family: "monospace"
                                    font.pixelSize: 10
                                    color: disabledPal.windowText
                                    elide: Text.ElideMiddle
                                }

                                Label {
                                    text: String(cardWrapper.sourceCount) + " src · score " + cardWrapper.score.toFixed(1)
                                    font.family: "monospace"
                                    font.pixelSize: 10
                                    color: disabledPal.windowText
                                }
                            }
                        }
                    }
                }
            }

            // Graceful Empty / Disconnected State
            ColumnLayout {
                anchors.centerIn: parent
                visible: root.client.searchResults.count === 0
                spacing: 10
                width: Math.min(parent.width - 40, 440)

                Label {
                    Layout.alignment: Qt.AlignHCenter
                    text: !root.client.connected
                        ? "Waiting for boreald (dev.boreal.Store1)"
                        : (root.client.busy ? "Searching Boreal catalog..." : "No matching software found")
                    font.bold: true
                    font.pixelSize: 16
                    color: pal.windowText
                }

                Label {
                    Layout.fillWidth: true
                    horizontalAlignment: Text.AlignHCenter
                    text: !root.client.connected
                        ? "Boreal Qt is a thin D-Bus frontend with zero embedded SQLite or Rust FFI. Start boreald or click Reconnect below."
                        : "Try broadening your search terms, clearing filter chips, or syncing the local catalog."
                    font.pixelSize: 13
                    color: disabledPal.windowText
                    wrapMode: Text.Wrap
                }

                RowLayout {
                    Layout.alignment: Qt.AlignHCenter
                    spacing: 10

                    Button {
                        visible: !root.client.connected
                        text: "Reconnect to boreald"
                        highlighted: true
                        onClicked: root.client.reconnect()
                    }

                    Button {
                        visible: root.client.connected
                        text: "Sync Catalog"
                        highlighted: true
                        enabled: !root.client.busy
                        onClicked: root.client.triggerSync(false)
                    }

                    Button {
                        visible: root.client.connected && (root.filterVerified || root.filterFoss || root.filterCli || searchField.text.length > 0)
                        text: "Clear Filters"
                        onClicked: {
                            searchField.text = ""
                            root.filterVerified = false
                            root.filterFoss = false
                            root.filterCli = false
                            root.runSearchNow()
                        }
                    }
                }
            }
        }
    }
}
