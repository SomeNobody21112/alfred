pragma Singleton
pragma ComponentBehavior: Bound

import QtQuick
import Quickshell

/**
 * Alfred, the voice assistant: live state from his sidecar
 * (~/Projects/voice-agent/alfred/followup, http://127.0.0.1:7342).
 * Fast poll for the orb (state, mic level), slow poll for the sidebar
 * (timeline, conversation) only while someone is looking at it.
 */
Singleton {
    id: root
    readonly property string base: "http://127.0.0.1:7342"

    property bool online: false
    property string daemonState: ""
    property string phase: ""
    property real level: 0          // mic RMS (int16 scale)
    property real score: 0          // latest wake-word confidence, 0..1
    property bool listening: false  // follow-up window open (no wake word needed)
    property bool asleep: false     // deep sleep: only "Alfred, wake up" brings him back
    property bool muted: false      // deep sleep button: not listening at all, only the button wakes him
    property real lastWake: 0       // unix seconds
    property var events: []
    property var turns: []
    property int detailViewers: 0   // sidebar tab increments while visible
    signal openPanel()              // the orb was clicked: show the Alfred sidebar tab

    // What the orb shows.
    readonly property string mode: !online ? "offline"
        : muted ? "muted"
        : asleep ? "sleeping"
        : (listening || daemonState === "AssistantRecording") ? "listening"
        : daemonState === "AssistantThinking" ? (phase === "synthesising" ? "synthesising" : "thinking")
        : daemonState === "AssistantSpeaking" ? "speaking"
        : "asleep"
    readonly property bool awake: mode === "listening" || mode === "thinking"
        || mode === "synthesising" || mode === "speaking"
    // Mic loudness mapped to 0..1 (quiet room ~70 -> 0, normal speech ~3000 -> ~1).
    readonly property real voiceLevel: Math.max(0, Math.min(1, (Math.log(1 + level) / Math.LN10 - 1.9) / 1.6))

    readonly property var modeText: ({
        "offline": ["Offline", "The Alfred sidecar isn't running"],
        "asleep": ["Asleep", "Say \"Alfred\" to wake him"],
        "sleeping": ["Deep sleep", "Say \"Alfred, wake up\""],
        "muted": ["Not listening", "Mic off for Alfred until you press Wake up"],
        "listening": ["Listening", "Go ahead, sir"],
        "thinking": ["Thinking", "Working on it"],
        "synthesising": ["Composing", "Finding the words"],
        "speaking": ["Speaking", ""],
    })

    function get(path, onJson) {
        const xhr = new XMLHttpRequest();
        xhr.open("GET", root.base + path);
        xhr.onreadystatechange = function() {
            if (xhr.readyState !== XMLHttpRequest.DONE) return;
            if (xhr.status !== 200) { root.online = false; return; }
            try { onJson(JSON.parse(xhr.responseText)); root.online = true; }
            catch (e) { root.online = false; }
        };
        xhr.send();
    }

    // The deep-sleep button: on = Fono stopped, nothing is heard until it is pressed again.
    function setDeepSleep(on) {
        root.muted = on;  // show it at once; the next poll confirms
        const xhr = new XMLHttpRequest();
        xhr.open("POST", root.base + "/deep-sleep");
        xhr.setRequestHeader("Content-Type", "application/json");
        xhr.send(JSON.stringify({ on: on }));
    }

    Timer {
        interval: 120; running: true; repeat: true
        onTriggered: root.get("/state?lite", s => {
            root.daemonState = s.state; root.phase = s.phase; root.level = s.level;
            root.score = s.score; root.listening = s.listening; root.lastWake = s.lastWake;
            root.asleep = s.asleep ?? false;
            root.muted = s.muted ?? false;
        })
    }
    Timer {
        interval: 1000; running: root.detailViewers > 0; repeat: true; triggeredOnStart: true
        onTriggered: root.get("/state", s => { root.events = s.events; root.turns = s.turns; })
    }
}
