// Oxilift theme singleton (Qt 6 / QML). Generated from tokens.json.
// Register in qmldir:  singleton Theme 1.0 Theme.qml
pragma Singleton
import QtQuick

QtObject {
    // Follows the desktop by default; Settings > Appearance can force it.
    property bool dark: Qt.styleHints.colorScheme === Qt.ColorScheme.Dark

    function pick(d, l) { return dark ? d : l }

    // Surfaces
    readonly property color bgWindow:      pick("#111214", "#FBFAF9")
    readonly property color bgSidebar:     pick("#0D0E10", "#F3F1EE")
    readonly property color surface:       pick("#16171A", "#FFFFFF")
    readonly property color surfaceRaised: pick("#1D1F23", "#F1EEE9")
    readonly property color border:        pick("#24262B", "#E4E0DA")
    readonly property color borderStrong:  pick("#33363C", "#D9D4CD")

    // Text
    readonly property color text:       pick("#ECECEE", "#1B1A19")
    readonly property color textMuted:  pick("#A1A4AB", "#5D5954")
    readonly property color textSubtle: pick("#8A8E96", "#6F6A64")

    // Accent (copper)
    readonly property color accent:       "#B35A24"   // fills; white text on top
    readonly property color accentText:   pick("#E8955C", "#8F4419")
    readonly property color accentSubtle: pick("#2A1A10", "#F6E6DA")

    // Status
    readonly property color success:       pick("#4FB5A0", "#217A68")
    readonly property color successSubtle: pick("#10221E", "#E3F1ED")
    readonly property color warning:       pick("#D9A441", "#9A6B12")
    readonly property color warningSubtle: pick("#2A2312", "#F8EDD6")
    readonly property color danger:        pick("#E5675C", "#B3362D")
    readonly property color dangerFill:    "#C4413A"
    readonly property color dangerSubtle:  pick("#2C1513", "#FBE6E3")

    // Type
    readonly property int fontDisplay: 20
    readonly property int fontTitle:   15
    readonly property int fontBody:    13
    readonly property int fontLabel:   12
    readonly property int fontCaption: 11

    // Spacing & radius
    readonly property int s1: 4
    readonly property int s2: 8
    readonly property int s3: 12
    readonly property int s4: 16
    readonly property int s5: 20
    readonly property int s6: 24
    readonly property int s8: 32
    readonly property int radiusControl: 6
    readonly property int radiusButton:  7
    readonly property int radiusCard:    10
    readonly property int radiusDialog:  12

    // Metrics
    readonly property int sidebarWidth: 216
    readonly property int railWidth:    52
    readonly property int headerHeight: 52
    readonly property int rowHeight:    44
    readonly property int controlHeight: 30
    readonly property int compactBelow: 900

    // Motion
    readonly property int durationFast:   120
    readonly property int durationNormal: 180
}
