import qs
import qs.services
import qs.modules.common
import QtQuick
import Quickshell
import Quickshell.Wayland
import Quickshell.Hyprland

/**
 * Small floating Alfred orb at the bottom of the focused screen. Appears only
 * while he is awake (listening / thinking / composing / speaking), fades out
 * shortly after he goes back to sleep. Click it to open his sidebar tab;
 * everywhere else stays click-through, and it never takes keyboard focus.
 */
Scope {
    id: root
    property bool shown: Alfred.awake
    readonly property int size: 112

    // Linger a moment after he sleeps, so the fade-out is seen.
    property bool lingering: false
    onShownChanged: if (!shown) { lingering = true; lingerTimer.restart(); }
    Timer { id: lingerTimer; interval: 700; onTriggered: root.lingering = false }

    Loader {
        active: root.shown || root.lingering
        sourceComponent: PanelWindow {
            id: win
            screen: Quickshell.screens.find(s => s.name === Hyprland.focusedMonitor?.name) ?? null
            color: "transparent"
            WlrLayershell.namespace: "quickshell:alfred"
            WlrLayershell.layer: WlrLayer.Overlay
            WlrLayershell.keyboardFocus: WlrKeyboardFocus.None
            exclusionMode: ExclusionMode.Ignore
            exclusiveZone: 0
            anchors.bottom: true
            margins.bottom: 28
            implicitWidth: root.size
            implicitHeight: root.size
            mask: Region { item: disc }  // only the disc takes clicks

            Rectangle {  // frosted glass disc (Hyprland blurs behind it)
                id: disc
                anchors.fill: parent
                radius: width / 2
                color: Qt.rgba(Appearance.colors.colLayer0.r, Appearance.colors.colLayer0.g,
                               Appearance.colors.colLayer0.b, 0.45)
                border.width: 1
                border.color: Qt.rgba(Appearance.colors.colPrimary.r, Appearance.colors.colPrimary.g,
                                      Appearance.colors.colPrimary.b, 0.25)
                opacity: root.shown ? 1 : 0
                scale: root.shown ? 1 : 0.6
                Behavior on opacity { NumberAnimation { duration: 350; easing.type: Easing.OutCubic } }
                Behavior on scale { NumberAnimation { duration: 450; easing.type: Easing.OutBack } }

                MouseArea {
                    anchors.fill: parent
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        Alfred.openPanel();
                        GlobalStates.sidebarLeftOpen = true;
                    }
                }

                AlfredSphere {
                    anchors.fill: parent
                    anchors.margins: 4
                    dots: 120
                }
            }
        }
    }
}
