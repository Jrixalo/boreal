// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Rectangle {
    id: root

    required property var client
    property bool expanded: false
    signal toggleRequested()

    implicitHeight: expanded ? 248 : 42
    color: pal.alternateBase
    clip: true

    Behavior on implicitHeight {
        NumberAnimation {
            duration: 160
            easing.type: Easing.OutCubic
        }
    }

    SystemPalette {
        id: pal
        colorGroup: SystemPalette.Active
    }

    SystemPalette {
        id: disabledPal
        colorGroup: SystemPalette.Disabled
    }

    Rectangle {
        anchors.top: parent.top
        anchors.left: parent.left
        anchors.right: parent.right
        height: 1
        color: Qt.alpha(pal.mid, 0.55)
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // Drawer Handle / Header Bar
        Item {
            Layout.fillWidth: true
            Layout.preferredHeight: 42

            MouseArea {
                anchors.fill: parent
                cursorShape: Qt.PointingHandCursor
                onClicked: root.toggleRequested()
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 14
                anchors.rightMargin: 10
                spacing: 10

                Label {
                    text: root.expanded ? "▾" : "▴"
                    font.pixelSize: 13
                    color: pal.windowText
                }

                Label {
                    text: "Activity Queue"
                    font.bold: true
                    font.pixelSize: 13
                    color: pal.windowText
                }

                Rectangle {
                    visible: root.client.activeQueueCount > 0
                    radius: 8
                    color: pal.highlight
                    implicitWidth: activeLbl.implicitWidth + 12
                    implicitHeight: 18

                    Label {
                        id: activeLbl
                        anchors.centerIn: parent
                        text: String(root.client.activeQueueCount) + " active"
                        font.pixelSize: 10
                        font.bold: true
                        color: pal.highlightedText
                    }
                }

                Label {
                    Layout.fillWidth: true
                    text: root.client.queue.count === 0
                        ? "No recent transactions in state.db"
                        : String(root.client.queue.count) + " recorded transactions"
                    font.pixelSize: 12
                    color: disabledPal.windowText
                    elide: Text.ElideRight
                }

                Button {
                    text: "Refresh"
                    flat: true
                    enabled: !root.client.busy
                    onClicked: root.client.refreshQueue()
                }
            }
        }

        // Expanded Queue List
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 1
            visible: root.expanded
            color: Qt.alpha(pal.mid, 0.35)
        }

        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: root.expanded

            ListView {
                id: queueList
                anchors.fill: parent
                anchors.margins: 10
                spacing: 8
                clip: true
                visible: root.client.queue.count > 0
                model: root.client.queue

                ScrollBar.vertical: ScrollBar {
                    policy: ScrollBar.AsNeeded
                }

                delegate: Rectangle {
                    id: txCard

                    required property string txId
                    required property string txState
                    required property string stateLabel
                    required property bool phaseCancellable
                    required property bool isTerminal
                    required property string backend
                    required property string operation
                    required property string laneLabel
                    required property string targetsSummary
                    required property double progressPct
                    required property string transferProgressText
                    required property string errorDetail

                    width: queueList.width
                    implicitHeight: txRow.implicitHeight + 14
                    radius: 8
                    color: pal.base
                    border.width: 1
                    border.color: Qt.alpha(pal.mid, 0.4)

                    RowLayout {
                        id: txRow
                        anchors.fill: parent
                        anchors.margins: 8
                        spacing: 10

                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 4

                            RowLayout {
                                Layout.fillWidth: true
                                spacing: 6

                                Label {
                                    text: txCard.operation + " · " + txCard.backend
                                    font.bold: true
                                    font.pixelSize: 12
                                    color: pal.windowText
                                }

                                Rectangle {
                                    radius: 4
                                    color: txCard.txState === "failed"
                                        ? Qt.alpha("#c0392b", 0.2)
                                        : (txCard.txState === "committed"
                                            ? Qt.alpha("#27ae60", 0.2)
                                            : Qt.alpha(pal.highlight, 0.18))
                                    implicitWidth: stateLbl.implicitWidth + 10
                                    implicitHeight: 18

                                    Label {
                                        id: stateLbl
                                        anchors.centerIn: parent
                                        text: txCard.stateLabel
                                        font.pixelSize: 10
                                        font.bold: true
                                        color: pal.windowText
                                    }
                                }

                                Label {
                                    text: txCard.laneLabel
                                    font.pixelSize: 10
                                    color: disabledPal.windowText
                                }

                                Label {
                                    visible: root.client.powerMode
                                    text: txCard.txId.slice(0, 8)
                                    font.family: "monospace"
                                    font.pixelSize: 10
                                    color: disabledPal.windowText
                                }

                                Item { Layout.fillWidth: true }

                                Label {
                                    visible: txCard.transferProgressText.length > 0
                                    text: txCard.transferProgressText
                                    font.pixelSize: 11
                                    color: disabledPal.windowText
                                }
                            }

                            Label {
                                Layout.fillWidth: true
                                text: txCard.targetsSummary
                                font.pixelSize: 11
                                color: pal.text
                                elide: Text.ElideRight
                            }

                            ProgressBar {
                                visible: !txCard.isTerminal && txCard.progressPct > 0
                                Layout.fillWidth: true
                                from: 0
                                to: 100
                                value: txCard.progressPct
                            }

                            Label {
                                visible: txCard.errorDetail.length > 0
                                Layout.fillWidth: true
                                text: txCard.errorDetail
                                font.pixelSize: 11
                                color: "#c0392b"
                                elide: Text.ElideRight
                            }
                        }

                        Button {
                            text: "Cancel"
                            enabled: txCard.phaseCancellable && !txCard.isTerminal
                            visible: !txCard.isTerminal
                            onClicked: root.client.cancelTransaction(txCard.txId)
                        }
                    }
                }
            }

            Label {
                anchors.centerIn: parent
                visible: root.client.queue.count === 0
                text: "Transaction queue is empty. Queued installs, updates, and offline plans from boreald appear here."
                font.pixelSize: 12
                color: disabledPal.windowText
            }
        }
    }
}
