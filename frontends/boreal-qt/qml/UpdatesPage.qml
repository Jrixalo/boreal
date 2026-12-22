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

    SystemPalette {
        id: pal
        colorGroup: SystemPalette.Active
    }

    SystemPalette {
        id: disabledPal
        colorGroup: SystemPalette.Disabled
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 18
        spacing: 14

        // Header Bar
        RowLayout {
            Layout.fillWidth: true
            spacing: 12

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 2

                Label {
                    text: "Two-Lane Updates"
                    font.bold: true
                    font.pixelSize: 20
                    color: pal.windowText
                }

                Label {
                    text: root.client.rpmLaneLabel.length > 0
                        ? root.client.rpmLaneLabel + " · " + root.client.coexistenceSummary
                        : root.client.coexistenceSummary
                    font.pixelSize: 12
                    color: disabledPal.windowText
                    elide: Text.ElideRight
                    Layout.fillWidth: true
                }
            }

            Button {
                text: "Check for Updates"
                highlighted: true
                enabled: !root.client.busy
                onClicked: root.client.refreshUpdates()
            }
        }

        // Advisory Banners (dnf5#2997 / PackageKit / TPM2-LUKS)
        Rectangle {
            Layout.fillWidth: true
            visible: root.client.invalidationWarning.length > 0
                || root.client.tpm2LuksAdvisory
                || root.client.packagekitCollisionRisk
            implicitHeight: advCol.implicitHeight + 16
            radius: 8
            color: Qt.rgba(0.85, 0.48, 0.12, 0.16)
            border.width: 1
            border.color: Qt.rgba(0.85, 0.48, 0.12, 0.5)

            ColumnLayout {
                id: advCol
                anchors.fill: parent
                anchors.margins: 8
                spacing: 4

                Label {
                    visible: root.client.invalidationWarning.length > 0
                    Layout.fillWidth: true
                    text: "Staged Offline Guard: " + root.client.invalidationWarning
                    font.pixelSize: 12
                    color: pal.windowText
                    wrapMode: Text.Wrap
                }

                Label {
                    visible: root.client.tpm2LuksAdvisory
                    Layout.fillWidth: true
                    text: "TPM2 / LUKS Firmware Advisory: A UEFI firmware capsule is queued. Have your LUKS recovery passphrase handy before rebooting."
                    font.pixelSize: 12
                    color: pal.windowText
                    wrapMode: Text.Wrap
                }

                Label {
                    visible: root.client.packagekitCollisionRisk
                    Layout.fillWidth: true
                    text: "Coexistence Guard: /system-update currently points to a PackageKit-prepared transaction."
                    font.pixelSize: 12
                    color: pal.windowText
                    wrapMode: Text.Wrap
                }
            }
        }

        // Scrollable Two-Lane Lists
        ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            contentWidth: availableWidth

            ColumnLayout {
                width: parent.width
                spacing: 18

                // ============================================================
                // Lane 1: Ready Now — Live / Zero Reboot
                // ============================================================
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: lane1Col.implicitHeight + 24
                    radius: 10
                    color: pal.base
                    border.width: 1
                    border.color: Qt.alpha(pal.mid, 0.45)

                    ColumnLayout {
                        id: lane1Col
                        anchors.fill: parent
                        anchors.margins: 12
                        spacing: 10

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            Rectangle {
                                Layout.preferredWidth: 10
                                Layout.preferredHeight: 10
                                radius: 5
                                color: "#27ae60"
                            }

                            Label {
                                text: "Lane 1 — Ready Now (Zero Reboot)"
                                font.bold: true
                                font.pixelSize: 15
                                color: pal.windowText
                                Layout.fillWidth: true
                            }

                            Label {
                                text: String(root.client.lane1Count) + " updates"
                                font.pixelSize: 12
                                color: disabledPal.windowText
                            }
                        }

                        Label {
                            visible: root.client.lane1Count === 0
                            text: "No live updates pending."
                            font.pixelSize: 12
                            color: disabledPal.windowText
                        }

                        Repeater {
                            model: root.client.updates
                            delegate: Rectangle {
                                id: l1Card

                                required property string canonicalId
                                required property string pkgName
                                required property string sourceKind
                                required property string sourceLabel
                                required property string origin
                                required property string installedEvr
                                required property string availableEvr
                                required property string downloadSizeText
                                required property bool isSecurity
                                required property string summary
                                required property bool isOfflineLane

                                visible: !isOfflineLane
                                Layout.fillWidth: true
                                implicitHeight: l1Row.implicitHeight + 16
                                radius: 8
                                color: pal.alternateBase

                                RowLayout {
                                    id: l1Row
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 10

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 2

                                        RowLayout {
                                            spacing: 6
                                            Label {
                                                text: l1Card.pkgName
                                                font.bold: true
                                                font.pixelSize: 13
                                                color: pal.windowText
                                            }
                                            Rectangle {
                                                visible: l1Card.isSecurity
                                                radius: 4
                                                color: "#c0392b"
                                                implicitWidth: sec1.implicitWidth + 10
                                                implicitHeight: 18
                                                Label {
                                                    id: sec1
                                                    anchors.centerIn: parent
                                                    text: "Security"
                                                    font.pixelSize: 10
                                                    font.bold: true
                                                    color: "#ffffff"
                                                }
                                            }
                                        }

                                        Label {
                                            text: l1Card.sourceLabel + " (" + l1Card.origin + ") · "
                                                + (l1Card.installedEvr.length > 0 ? l1Card.installedEvr + " -> " : "")
                                                + l1Card.availableEvr + " · " + l1Card.downloadSizeText
                                            font.family: root.client.powerMode ? "monospace" : ""
                                            font.pixelSize: 11
                                            color: disabledPal.windowText
                                            elide: Text.ElideRight
                                            Layout.fillWidth: true
                                        }

                                        Label {
                                            visible: l1Card.summary.length > 0
                                            text: l1Card.summary
                                            font.pixelSize: 11
                                            color: pal.text
                                            elide: Text.ElideRight
                                            Layout.fillWidth: true
                                        }
                                    }

                                    Button {
                                        text: "Inspect"
                                        flat: true
                                        onClicked: root.appSelected(l1Card.canonicalId)
                                    }

                                    Button {
                                        visible: root.client.powerMode
                                        text: "Queue"
                                        onClicked: {
                                            const backend = (l1Card.sourceKind === "flatpak") ? "flatpak" : "dnf5"
                                            root.client.enqueuePlan(backend, "upgrade", JSON.stringify([l1Card.pkgName]))
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // ============================================================
                // Lane 2: System, Drivers & Firmware — Applies on Next Restart
                // ============================================================
                Rectangle {
                    Layout.fillWidth: true
                    implicitHeight: lane2Col.implicitHeight + 24
                    radius: 10
                    color: pal.base
                    border.width: 1
                    border.color: Qt.alpha(pal.mid, 0.45)

                    ColumnLayout {
                        id: lane2Col
                        anchors.fill: parent
                        anchors.margins: 12
                        spacing: 10

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            Rectangle {
                                Layout.preferredWidth: 10
                                Layout.preferredHeight: 10
                                radius: 5
                                color: "#2980b9"
                            }

                            Label {
                                text: "Lane 2 — System, Drivers & Firmware (Applies on Reboot)"
                                font.bold: true
                                font.pixelSize: 15
                                color: pal.windowText
                                Layout.fillWidth: true
                            }

                            Rectangle {
                                visible: root.client.stagedOfflinePending
                                radius: 5
                                color: Qt.alpha(pal.highlight, 0.2)
                                implicitWidth: stgLbl.implicitWidth + 12
                                implicitHeight: 20
                                Label {
                                    id: stgLbl
                                    anchors.centerIn: parent
                                    text: "Offline Staged"
                                    font.pixelSize: 10
                                    font.bold: true
                                    color: pal.windowText
                                }
                            }

                            Label {
                                text: String(root.client.lane2Count) + " updates"
                                font.pixelSize: 12
                                color: disabledPal.windowText
                            }
                        }

                        // Atomic RPM Reboot Reasons (when present)
                        ColumnLayout {
                            visible: root.client.rpmRebootReasons.length > 0
                            Layout.fillWidth: true
                            spacing: 2

                            Label {
                                text: "Why RPM batch is held for offline reboot:"
                                font.pixelSize: 11
                                font.bold: true
                                color: disabledPal.windowText
                            }

                            Repeater {
                                model: root.client.rpmRebootReasons
                                delegate: Label {
                                    id: reasonItem
                                    required property string modelData
                                    Layout.fillWidth: true
                                    text: "• " + reasonItem.modelData
                                    font.pixelSize: 11
                                    color: disabledPal.windowText
                                    wrapMode: Text.Wrap
                                }
                            }
                        }

                        Label {
                            visible: root.client.lane2Count === 0
                            text: "No offline system or firmware updates pending."
                            font.pixelSize: 12
                            color: disabledPal.windowText
                        }

                        Repeater {
                            model: root.client.updates
                            delegate: Rectangle {
                                id: l2Card

                                required property string canonicalId
                                required property string pkgName
                                required property string sourceLabel
                                required property string origin
                                required property string installedEvr
                                required property string availableEvr
                                required property string downloadSizeText
                                required property bool isSecurity
                                required property var advisoryIds
                                required property string summary
                                required property bool isOfflineLane

                                visible: isOfflineLane
                                Layout.fillWidth: true
                                implicitHeight: l2Row.implicitHeight + 16
                                radius: 8
                                color: pal.alternateBase

                                RowLayout {
                                    id: l2Row
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 10

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 2

                                        RowLayout {
                                            spacing: 6
                                            Label {
                                                text: l2Card.pkgName
                                                font.bold: true
                                                font.pixelSize: 13
                                                color: pal.windowText
                                            }
                                            Rectangle {
                                                visible: l2Card.isSecurity
                                                radius: 4
                                                color: "#c0392b"
                                                implicitWidth: sec2.implicitWidth + 10
                                                implicitHeight: 18
                                                Label {
                                                    id: sec2
                                                    anchors.centerIn: parent
                                                    text: "Security"
                                                    font.pixelSize: 10
                                                    font.bold: true
                                                    color: "#ffffff"
                                                }
                                            }
                                            Label {
                                                visible: l2Card.advisoryIds.length > 0
                                                text: l2Card.advisoryIds.join(", ")
                                                font.family: "monospace"
                                                font.pixelSize: 10
                                                color: disabledPal.windowText
                                            }
                                        }

                                        Label {
                                            text: l2Card.sourceLabel + " (" + l2Card.origin + ") · "
                                                + (l2Card.installedEvr.length > 0 ? l2Card.installedEvr + " -> " : "")
                                                + l2Card.availableEvr + " · " + l2Card.downloadSizeText
                                            font.family: root.client.powerMode ? "monospace" : ""
                                            font.pixelSize: 11
                                            color: disabledPal.windowText
                                            elide: Text.ElideRight
                                            Layout.fillWidth: true
                                        }

                                        Label {
                                            visible: l2Card.summary.length > 0
                                            text: l2Card.summary
                                            font.pixelSize: 11
                                            color: pal.text
                                            elide: Text.ElideRight
                                            Layout.fillWidth: true
                                        }
                                    }

                                    Button {
                                        visible: !l2Card.canonicalId.startsWith("fwupd:")
                                        text: "Inspect"
                                        flat: true
                                        onClicked: root.appSelected(l2Card.canonicalId)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
