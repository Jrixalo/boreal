// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Dialog {
    id: root

    required property var client

    modal: true
    dim: true
    padding: 0
    closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside

    readonly property var app: root.client.selectedApp
    readonly property var perms: root.client.selectedPermissions

    SystemPalette {
        id: pal
        colorGroup: SystemPalette.Active
    }

    SystemPalette {
        id: disabledPal
        colorGroup: SystemPalette.Disabled
    }

    background: Rectangle {
        radius: 12
        color: pal.window
        border.width: 1
        border.color: Qt.alpha(pal.mid, 0.7)
    }

    function tierColor(tier) {
        if (tier === 1) return "#1e8449"
        if (tier === 2) return "#2471a3"
        if (tier === 3) return "#7d6608"
        if (tier === 4) return "#ba4a00"
        return "#922b21"
    }

    contentItem: ColumnLayout {
        spacing: 0

        // Sheet Header
        Rectangle {
            Layout.fillWidth: true
            implicitHeight: headerRow.implicitHeight + 24
            color: pal.alternateBase
            radius: 12

            // Square off bottom corners of header
            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 12
                color: pal.alternateBase
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 1
                color: Qt.alpha(pal.mid, 0.45)
            }

            RowLayout {
                id: headerRow
                anchors.fill: parent
                anchors.margins: 14
                spacing: 12

                Rectangle {
                    Layout.preferredWidth: 48
                    Layout.preferredHeight: 48
                    radius: 11
                    color: (root.app.accentColor && root.app.accentColor.length > 0)
                        ? Qt.alpha(root.app.accentColor, 0.22)
                        : Qt.alpha(pal.highlight, 0.2)
                    border.width: 1
                    border.color: Qt.alpha(pal.highlight, 0.4)

                    Image {
                        id: detailIcon
                        anchors.fill: parent
                        anchors.margins: 5
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        source: (root.app.iconLocalPath && root.app.iconLocalPath.length > 0)
                            ? "file://" + root.app.iconLocalPath
                            : ""
                        visible: status === Image.Ready
                    }

                    Label {
                        anchors.centerIn: parent
                        visible: !detailIcon.visible
                        text: (root.app.displayName && root.app.displayName.length > 0)
                            ? root.app.displayName.charAt(0).toUpperCase()
                            : "B"
                        font.bold: true
                        font.pixelSize: 20
                        color: pal.windowText
                    }
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 2

                    Label {
                        text: root.app.displayName || "Loading application..."
                        font.bold: true
                        font.pixelSize: 18
                        color: pal.windowText
                        elide: Text.ElideRight
                        Layout.fillWidth: true
                    }

                    Label {
                        text: {
                            const parts = []
                            if (root.app.developerName) parts.push(root.app.developerName)
                            if (root.app.appKindLabel) parts.push(root.app.appKindLabel)
                            if (root.app.licenseSpdx) parts.push(root.app.licenseSpdx)
                            if (root.client.powerMode && root.app.canonicalId) parts.push(root.app.canonicalId)
                            return parts.join(" · ")
                        }
                        font.pixelSize: 12
                        color: disabledPal.windowText
                        elide: Text.ElideRight
                        Layout.fillWidth: true
                    }
                }

                Button {
                    visible: !root.client.detailLoading && Boolean(root.app.primaryBackend) && Boolean(root.app.primaryTarget)
                    text: root.app.isInstalled ? "Queue Reinstall" : "Queue Install"
                    highlighted: !root.app.isInstalled
                    onClicked: {
                        const op = root.app.isInstalled ? "reinstall" : "install"
                        const targets = JSON.stringify([root.app.primaryTarget])
                        root.client.enqueuePlan(root.app.primaryBackend, op, targets)
                    }
                }

                ToolButton {
                    text: "✕"
                    onClicked: root.close()
                }
            }
        }

        // Loading State
        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: root.client.detailLoading

            ColumnLayout {
                anchors.centerIn: parent
                spacing: 10

                BusyIndicator {
                    Layout.alignment: Qt.AlignHCenter
                    running: root.client.detailLoading
                }

                Label {
                    text: "Loading provenance, sources, and sandbox permissions..."
                    color: disabledPal.windowText
                }
            }
        }

        // Scrollable Detail Content
        ScrollView {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: !root.client.detailLoading
            clip: true
            contentWidth: availableWidth

            ColumnLayout {
                width: parent.width
                anchors.margins: 18
                spacing: 16

                Item { Layout.preferredHeight: 4 }

                // Summary & Description
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.leftMargin: 18
                    Layout.rightMargin: 18
                    spacing: 6

                    Label {
                        Layout.fillWidth: true
                        text: root.app.summary || ""
                        font.pixelSize: 14
                        font.bold: true
                        color: pal.windowText
                        wrapMode: Text.Wrap
                    }

                    Label {
                        visible: Boolean(root.app.descriptionMd && root.app.descriptionMd.length > 0)
                        Layout.fillWidth: true
                        text: root.app.descriptionMd || ""
                        font.pixelSize: 13
                        color: pal.text
                        wrapMode: Text.Wrap
                    }
                }

                // ============================================================
                // Section 1: 4-Pillar Trust & Provenance
                // ============================================================
                Rectangle {
                    Layout.fillWidth: true
                    Layout.leftMargin: 18
                    Layout.rightMargin: 18
                    implicitHeight: trustCol.implicitHeight + 24
                    radius: 10
                    color: pal.base
                    border.width: 1
                    border.color: Qt.alpha(pal.mid, 0.45)

                    ColumnLayout {
                        id: trustCol
                        anchors.fill: parent
                        anchors.margins: 12
                        spacing: 10

                        Label {
                            text: "4-Pillar Trust & Provenance"
                            font.bold: true
                            font.pixelSize: 14
                            color: pal.windowText
                        }

                        GridLayout {
                            Layout.fillWidth: true
                            columns: 2
                            columnSpacing: 12
                            rowSpacing: 10

                            // Pillar 1: Provenance
                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: p1Col.implicitHeight + 16
                                radius: 8
                                color: Qt.alpha(root.tierColor(root.app.trustTier || 5), 0.12)
                                border.width: 1
                                border.color: Qt.alpha(root.tierColor(root.app.trustTier || 5), 0.4)

                                ColumnLayout {
                                    id: p1Col
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 3

                                    Label {
                                        text: "1. Provenance"
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: root.app.trustLabel || "Unclassified"
                                        font.bold: true
                                        font.pixelSize: 12
                                        color: pal.windowText
                                        wrapMode: Text.Wrap
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: root.app.provenanceReason || ""
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                        wrapMode: Text.Wrap
                                    }
                                }
                            }

                            // Pillar 2: Confinement
                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: p2Col.implicitHeight + 16
                                radius: 8
                                color: pal.alternateBase
                                border.width: 1
                                border.color: Qt.alpha(pal.mid, 0.35)

                                ColumnLayout {
                                    id: p2Col
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 3

                                    Label {
                                        text: "2. Confinement"
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: root.app.confinementLabel || "Unknown"
                                        font.bold: true
                                        font.pixelSize: 12
                                        color: pal.windowText
                                        wrapMode: Text.Wrap
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: {
                                            const holes = root.app.confinementHoles || []
                                            return holes.length > 0
                                                ? "Holes: " + holes.join(", ")
                                                : "No broad sandbox escape holes reported"
                                        }
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                        wrapMode: Text.Wrap
                                    }
                                }
                            }

                            // Pillar 3: Anti-Features & Health
                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: p3Col.implicitHeight + 16
                                radius: 8
                                color: pal.alternateBase
                                border.width: 1
                                border.color: Qt.alpha(pal.mid, 0.35)

                                ColumnLayout {
                                    id: p3Col
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 4

                                    Label {
                                        text: "3. Anti-Features & Health"
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                    }

                                    Label {
                                        visible: !root.app.antiFeatures || root.app.antiFeatures.length === 0
                                        text: "No anti-features detected"
                                        font.bold: true
                                        font.pixelSize: 12
                                        color: "#1e8449"
                                    }

                                    Repeater {
                                        model: root.app.antiFeatures || []
                                        delegate: Label {
                                            id: afItem
                                            required property var modelData
                                            Layout.fillWidth: true
                                            text: "• [" + afItem.modelData.code + "] " + afItem.modelData.detail
                                            font.pixelSize: 11
                                            color: pal.windowText
                                            wrapMode: Text.Wrap
                                        }
                                    }
                                }
                            }

                            // Pillar 4: Wayland & Display Fit
                            Rectangle {
                                Layout.fillWidth: true
                                implicitHeight: p4Col.implicitHeight + 16
                                radius: 8
                                color: pal.alternateBase
                                border.width: 1
                                border.color: Qt.alpha(pal.mid, 0.35)

                                ColumnLayout {
                                    id: p4Col
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 3

                                    Label {
                                        text: "4. Wayland / Hardware Fit"
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: root.app.waylandFitLabel || "Unknown"
                                        font.bold: true
                                        font.pixelSize: 12
                                        color: pal.windowText
                                        wrapMode: Text.Wrap
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: root.app.hasRootInstallScripts
                                            ? "Uses root-level package install scripts"
                                            : "No root package install scripts"
                                        font.pixelSize: 11
                                        color: disabledPal.windowText
                                        wrapMode: Text.Wrap
                                    }
                                }
                            }
                        }
                    }
                }

                // ============================================================
                // Section 2: Available Sources & CLI Binaries
                // ============================================================
                Rectangle {
                    Layout.fillWidth: true
                    Layout.leftMargin: 18
                    Layout.rightMargin: 18
                    implicitHeight: srcCol.implicitHeight + 24
                    radius: 10
                    color: pal.base
                    border.width: 1
                    border.color: Qt.alpha(pal.mid, 0.45)

                    ColumnLayout {
                        id: srcCol
                        anchors.fill: parent
                        anchors.margins: 12
                        spacing: 8

                        Label {
                            text: "Available Sources"
                            font.bold: true
                            font.pixelSize: 14
                            color: pal.windowText
                        }

                        Repeater {
                            model: root.app.packages || []
                            delegate: Rectangle {
                                id: pkgItem
                                required property var modelData
                                Layout.fillWidth: true
                                implicitHeight: pkgRow.implicitHeight + 14
                                radius: 7
                                color: pal.alternateBase

                                RowLayout {
                                    id: pkgRow
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 10

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 2

                                        Label {
                                            text: pkgItem.modelData.sourceLabel + " · " + pkgItem.modelData.origin + " (" + pkgItem.modelData.scope + ")"
                                            font.bold: true
                                            font.pixelSize: 12
                                            color: pal.windowText
                                        }

                                        Label {
                                            text: {
                                                const evr = pkgItem.modelData.installedEvr || pkgItem.modelData.availableEvr || pkgItem.modelData.branch || "latest"
                                                let base = pkgItem.modelData.pkgName + " — " + evr
                                                if (root.client.powerMode && pkgItem.modelData.refString) {
                                                    base += " [" + pkgItem.modelData.refString + "]"
                                                }
                                                return base
                                            }
                                            font.family: root.client.powerMode ? "monospace" : ""
                                            font.pixelSize: 11
                                            color: disabledPal.windowText
                                            elide: Text.ElideMiddle
                                            Layout.fillWidth: true
                                        }
                                    }

                                    Rectangle {
                                        visible: pkgItem.modelData.isInstalled
                                        radius: 5
                                        color: Qt.alpha("#27ae60", 0.2)
                                        implicitWidth: instLbl.implicitWidth + 10
                                        implicitHeight: 20

                                        Label {
                                            id: instLbl
                                            anchors.centerIn: parent
                                            text: "Installed"
                                            font.pixelSize: 10
                                            font.bold: true
                                            color: "#1e8449"
                                        }
                                    }
                                }
                            }
                        }

                        // CLI Binaries if present
                        Flow {
                            visible: Boolean(root.app.binaries && root.app.binaries.length > 0)
                            Layout.fillWidth: true
                            spacing: 6

                            Label {
                                text: "Binaries:"
                                font.pixelSize: 12
                                color: disabledPal.windowText
                            }

                            Repeater {
                                model: root.app.binaries || []
                                delegate: Rectangle {
                                    id: binItem
                                    required property var modelData
                                    radius: 5
                                    color: Qt.alpha(pal.highlight, 0.16)
                                    implicitWidth: bLbl.implicitWidth + 12
                                    implicitHeight: 22

                                    Label {
                                        id: bLbl
                                        anchors.centerIn: parent
                                        text: root.client.powerMode
                                            ? binItem.modelData.fullPath
                                            : binItem.modelData.binName
                                        font.family: "monospace"
                                        font.pixelSize: 11
                                        color: pal.windowText
                                    }
                                }
                            }
                        }
                    }
                }

                // ============================================================
                // Section 3: Capabilities & Flatpak Permissions Reset
                // ============================================================
                Rectangle {
                    Layout.fillWidth: true
                    Layout.leftMargin: 18
                    Layout.rightMargin: 18
                    implicitHeight: permCol.implicitHeight + 24
                    radius: 10
                    color: pal.base
                    border.width: 1
                    border.color: Qt.alpha(pal.mid, 0.45)

                    ColumnLayout {
                        id: permCol
                        anchors.fill: parent
                        anchors.margins: 12
                        spacing: 10

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8

                            Label {
                                text: "Capabilities & Sandbox Permissions"
                                font.bold: true
                                font.pixelSize: 14
                                color: pal.windowText
                                Layout.fillWidth: true
                            }

                            BusyIndicator {
                                running: root.client.permissionsLoading
                                visible: root.client.permissionsLoading
                                implicitWidth: 18
                                implicitHeight: 18
                            }

                            Button {
                                visible: Boolean(root.app.hasFlatpakPackage)
                                text: "Refresh Overrides"
                                flat: true
                                enabled: !root.client.permissionsLoading
                                onClicked: root.client.loadPermissions(root.app.flatpakAppId)
                            }

                            Button {
                                visible: Boolean(root.app.hasFlatpakPackage)
                                text: "Reset User Overrides"
                                enabled: !root.client.permissionsLoading && Boolean(root.perms.hasUserOverride)
                                onClicked: root.client.resetPermissions(root.app.flatpakAppId)
                            }
                        }

                        Label {
                            visible: Boolean(root.app.hasFlatpakPackage)
                            Layout.fillWidth: true
                            text: {
                                if (root.perms.loaded) {
                                    const status = root.perms.hasUserOverride
                                        ? "User Flatpak overrides active"
                                        : "Using default Flatpak sandbox metadata"
                                    return status + " · " + (root.perms.confinementLabel || "")
                                }
                                if (root.perms.error) {
                                    return "Live override inspection unavailable: " + root.perms.error
                                }
                                return "Querying dev.boreal.Store1.Permissions.GetFlatpakOverrides..."
                            }
                            font.pixelSize: 12
                            color: disabledPal.windowText
                            wrapMode: Text.Wrap
                        }

                        Label {
                            visible: !root.app.hasFlatpakPackage
                            Layout.fillWidth: true
                            text: "Not a Flatpak package — host packages execute without Flatpak bubblewrap confinement."
                            font.pixelSize: 12
                            color: disabledPal.windowText
                            wrapMode: Text.Wrap
                        }

                        Repeater {
                            model: (root.perms.loaded && root.perms.entries && root.perms.entries.length > 0)
                                ? root.perms.entries
                                : (root.app.permissions || [])
                            delegate: RowLayout {
                                id: permItem
                                required property var modelData
                                Layout.fillWidth: true
                                spacing: 8

                                Rectangle {
                                    radius: 4
                                    color: Qt.alpha(pal.mid, 0.25)
                                    implicitWidth: catLbl.implicitWidth + 10
                                    implicitHeight: 20

                                    Label {
                                        id: catLbl
                                        anchors.centerIn: parent
                                        text: permItem.modelData.category
                                        font.pixelSize: 10
                                        font.bold: true
                                        color: pal.windowText
                                    }
                                }

                                Label {
                                    Layout.fillWidth: true
                                    text: permItem.modelData.target + " (" + permItem.modelData.accessMode + ")"
                                    font.family: "monospace"
                                    font.pixelSize: 11
                                    color: pal.text
                                    elide: Text.ElideRight
                                }

                                Label {
                                    text: permItem.modelData.isOverridden ? "overridden · " + permItem.modelData.riskTier : permItem.modelData.riskTier
                                    font.pixelSize: 11
                                    color: permItem.modelData.riskTier === "high" || permItem.modelData.riskTier === "critical"
                                        ? "#c0392b"
                                        : disabledPal.windowText
                                }
                            }
                        }
                    }
                }

                Item { Layout.preferredHeight: 12 }
            }
        }
    }
}
