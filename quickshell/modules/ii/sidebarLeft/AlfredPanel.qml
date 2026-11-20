import qs
import qs.services
import qs.modules.common
import qs.modules.common.widgets
import qs.modules.ii.alfred
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/**
 * Left-sidebar tab for Alfred: his sphere and state, when he last woke,
 * the shared To Do list, the conversation and a timeline of what he did.
 */
Item {
    id: root
    // Fetch the heavy details (timeline, conversation) only while this tab is on screen.
    readonly property bool looking: GlobalStates.sidebarLeftOpen && (SwipeView.isCurrentItem ?? true)
    onLookingChanged: Alfred.detailViewers += looking ? 1 : -1
    Component.onDestruction: if (looking) Alfred.detailViewers -= 1

    property real now: Date.now() / 1000
    Timer { interval: 1000; running: root.looking; repeat: true; onTriggered: root.now = Date.now() / 1000 }

    function ago(t) {
        if (!t) return "not yet";
        const s = Math.max(0, Math.round(now - t));
        return s < 60 ? `${s} s ago` : s < 3600 ? `${Math.round(s / 60)} min ago`
            : Qt.formatTime(new Date(t * 1000), "hh:mm");
    }
    function hhmm(t) { return Qt.formatTime(new Date(t * 1000), "hh:mm"); }

    component SectionTitle: StyledText {
        Layout.topMargin: 8
        font.pixelSize: Appearance.font.pixelSize.smaller
        font.weight: Font.DemiBold
        font.letterSpacing: 1.2
        color: Appearance.colors.colSubtext
        text: ""
    }
    component Meter: Rectangle {
        property real value: 0
        property color fill: Appearance.colors.colPrimary
        Layout.fillWidth: true
        implicitHeight: 6
        radius: 3
        color: Appearance.colors.colLayer2
        Rectangle {
            width: parent.width * Math.max(0, Math.min(1, parent.value))
            height: parent.height
            radius: 3
            color: parent.fill
            Behavior on width { NumberAnimation { duration: 120 } }
        }
    }

    StyledFlickable {
        anchors.fill: parent
        anchors.margins: 12
        contentHeight: col.implicitHeight
        clip: true

        ColumnLayout {
            id: col
            width: parent.width
            spacing: 6

            AlfredSphere {
                Layout.alignment: Qt.AlignHCenter
                Layout.preferredWidth: 210
                Layout.preferredHeight: 210
                running: root.looking
            }
            StyledText {
                Layout.alignment: Qt.AlignHCenter
                text: Alfred.modeText[Alfred.mode][0]
                font.pixelSize: Appearance.font.pixelSize.title
                font.weight: Font.DemiBold
                color: Appearance.colors.colOnLayer1
            }
            StyledText {
                Layout.alignment: Qt.AlignHCenter
                text: Alfred.modeText[Alfred.mode][1]
                color: Appearance.colors.colSubtext
            }
            // Deep sleep button: for noisy places, Alfred stops listening entirely.
            RippleButton {
                Layout.alignment: Qt.AlignHCenter
                Layout.topMargin: 4
                implicitHeight: 34
                implicitWidth: sleepRow.implicitWidth + 28
                buttonRadius: Appearance.rounding.full
                enabled: Alfred.online
                toggled: Alfred.muted
                colBackground: Appearance.colors.colLayer2
                onClicked: Alfred.setDeepSleep(!Alfred.muted)
                contentItem: RowLayout {
                    id: sleepRow
                    anchors.centerIn: parent
                    spacing: 6
                    MaterialSymbol {
                        text: Alfred.muted ? "mic" : "mic_off"
                        iconSize: Appearance.font.pixelSize.larger
                        color: Alfred.muted ? Appearance.colors.colOnPrimary : Appearance.colors.colOnLayer2
                    }
                    StyledText {
                        text: Alfred.muted ? "Wake up" : "Deep sleep"
                        color: Alfred.muted ? Appearance.colors.colOnPrimary : Appearance.colors.colOnLayer2
                    }
                }
            }

            // ---- vitals ----
            GridLayout {
                Layout.fillWidth: true
                Layout.topMargin: 10
                columns: 2
                columnSpacing: 12
                rowSpacing: 6
                StyledText { text: "Last woke"; color: Appearance.colors.colSubtext; font.pixelSize: Appearance.font.pixelSize.smaller }
                StyledText { Layout.alignment: Qt.AlignRight; text: root.ago(Alfred.lastWake); color: Appearance.colors.colOnLayer1; font.pixelSize: Appearance.font.pixelSize.smaller }
                StyledText { text: "Microphone"; color: Appearance.colors.colSubtext; font.pixelSize: Appearance.font.pixelSize.smaller }
                Meter { value: Alfred.voiceLevel; fill: Appearance.colors.colPrimary }
                StyledText { text: "Wake confidence"; color: Appearance.colors.colSubtext; font.pixelSize: Appearance.font.pixelSize.smaller }
                Meter { value: Alfred.score; fill: Alfred.score >= 0.88 ? "#ff2a3d" : Appearance.colors.colSecondary }
            }

            // ---- to-do (the same list as the right sidebar's To Do tab) ----
            SectionTitle { text: `TO-DO  ·  ${Todo.list.filter(i => !i.done).length} OPEN` }
            Repeater {
                model: Todo.list.map((item, index) => ({ item, index })).filter(e => !e.item.done)
                delegate: RowLayout {
                    id: todoRow
                    required property var modelData
                    Layout.fillWidth: true
                    spacing: 8
                    RippleButton {
                        implicitWidth: 26; implicitHeight: 26
                        buttonRadius: Appearance.rounding.full
                        onClicked: Todo.markDone(todoRow.modelData.index)
                        contentItem: MaterialSymbol {
                            anchors.centerIn: parent
                            text: "radio_button_unchecked"
                            iconSize: Appearance.font.pixelSize.larger
                            color: Appearance.colors.colPrimary
                        }
                    }
                    StyledText {
                        Layout.fillWidth: true
                        text: todoRow.modelData.item.content
                        wrapMode: Text.Wrap
                        color: Appearance.colors.colOnLayer1
                    }
                }
            }
            StyledText {
                visible: Todo.list.filter(i => !i.done).length === 0
                text: "Nothing open. Try \"Alfred, add buy milk to my list.\""
                color: Appearance.colors.colSubtext
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            // ---- conversation ----
            SectionTitle { text: "CONVERSATION" }
            Repeater {
                model: Alfred.turns.slice(-10)
                delegate: Rectangle {
                    id: msg
                    required property var modelData
                    readonly property bool mine: modelData.role === "user"
                    Layout.alignment: mine ? Qt.AlignRight : Qt.AlignLeft
                    implicitWidth: Math.min(col.width * 0.85, bubble.implicitWidth + 20)
                    implicitHeight: bubble.implicitHeight + 14
                    radius: Appearance.rounding.small
                    color: mine ? Appearance.colors.colPrimaryContainer : Appearance.colors.colLayer2
                    ColumnLayout {
                        id: bubble
                        anchors.fill: parent
                        anchors.margins: 7
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        spacing: 2
                        StyledText {
                            Layout.fillWidth: true
                            Layout.maximumWidth: col.width * 0.85 - 20
                            text: msg.modelData.text || "(no words)"
                            wrapMode: Text.Wrap
                            color: msg.mine ? Appearance.colors.colOnPrimaryContainer : Appearance.colors.colOnLayer1
                        }
                        StyledText {
                            text: (msg.mine ? "You" : "Alfred") + " · " + root.hhmm(msg.modelData.t)
                            font.pixelSize: Appearance.font.pixelSize.smallest
                            color: Appearance.colors.colSubtext
                        }
                    }
                }
            }

            // ---- timeline ----
            SectionTitle { text: "TIMELINE" }
            Repeater {
                model: Alfred.events.slice(-14).reverse()
                delegate: RowLayout {
                    id: ev
                    required property var modelData
                    Layout.fillWidth: true
                    spacing: 8
                    StyledText {
                        text: root.hhmm(ev.modelData.t)
                        font.pixelSize: Appearance.font.pixelSize.smaller
                        color: Appearance.colors.colSubtext
                    }
                    MaterialSymbol {
                        iconSize: Appearance.font.pixelSize.normal
                        text: ({ "wake": "hearing", "listen": "mic", "reply": "record_voice_over",
                                 "sleep": "bedtime", "asleep": "do_not_disturb_on", "false-wake": "hearing_disabled", "error": "error",
                                 "todo": "task_alt", "negative": "graphic_eq" })[ev.modelData.kind] ?? "circle"
                        color: ev.modelData.kind === "error" || ev.modelData.kind === "false-wake"
                            ? Appearance.colors.colError : Appearance.colors.colPrimary
                    }
                    StyledText {
                        Layout.fillWidth: true
                        text: ev.modelData.text
                        wrapMode: Text.Wrap
                        font.pixelSize: Appearance.font.pixelSize.smaller
                        color: Appearance.colors.colOnLayer1
                    }
                }
            }
        }
    }
}
