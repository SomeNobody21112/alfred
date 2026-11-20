import QtQuick
import qs.services

/**
 * Alfred's dot sphere, drawn by a GPU shader (shaders/orb.frag). Each state
 * has its own motion, blended smoothly:
 *  asleep        slow drift, breathing, dimmed
 *  sleeping      deep sleep: barely turning, dim, slow breath
 *  listening     steady spin, the surface ripples with your voice
 *  thinking      contracts, spins faster, the equator sways ahead of the poles
 *  synthesising  a band of light sweeps over the sphere as the words form
 *  speaking      speech-like waves roll from pole to pole
 * All motion is a smooth field over the sphere, so dots never cross or pile
 * up; only a few numbers change per frame on the CPU.
 */
Item {
    id: root
    property string mode: Alfred.mode
    property real voice: Alfred.voiceLevel
    property int dots: 160
    property color dotColor: "#ff2a3d"
    property bool running: visible

    readonly property var targets: ({
        "offline":      { spin: 0.10, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.80, alpha: 0.30, breathe: 0.5 },
        "asleep":       { spin: 0.22, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.88, alpha: 0.60, breathe: 1 },
        "sleeping":     { spin: 0.06, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.80, alpha: 0.35, breathe: 0.6 },
        "muted":        { spin: 0.00, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.76, alpha: 0.22, breathe: 0 },
        "listening":    { spin: 0.45, swirl: 0, ring: 0, wave: 0, ripple: 1, scale: 0.95, alpha: 1.00, breathe: 0.3 },
        "thinking":     { spin: 1.10, swirl: 1, ring: 0, wave: 0, ripple: 0, scale: 0.84, alpha: 0.95, breathe: 0 },
        "synthesising": { spin: 0.90, swirl: 0.3, ring: 1, wave: 0, ripple: 0, scale: 0.93, alpha: 1.00, breathe: 0 },
        "speaking":     { spin: 0.55, swirl: 0, ring: 0, wave: 1, ripple: 0, scale: 0.93, alpha: 1.00, breathe: 0 },
    })
    property var cur: Object.assign({}, targets["asleep"])
    property real t: 0
    property real lvl: 0

    FrameAnimation {
        running: root.running
        onTriggered: {
            const dt = Math.min(frameTime, 0.05);
            root.t += dt;
            const tg = root.targets[root.mode] || root.targets["asleep"], c = root.cur;
            const k = 1 - Math.pow(0.03, dt);  // about a second to blend into a new state
            for (const key in tg) c[key] += (tg[key] - c[key]) * k;
            root.lvl += (root.voice - root.lvl) * (1 - Math.pow(0.002, dt));
            fx.time = root.t;
            fx.spinA += c.spin * dt;
            fx.swirl = c.swirl;
            fx.ring = c.ring;
            fx.wave = c.wave;
            fx.ripple = c.ripple;
            fx.scaleK = c.scale;
            fx.alphaK = c.alpha;
            fx.breathe = c.breathe;
            fx.level = root.lvl;
            fx.env = 0.55 + 0.45 * Math.abs(Math.sin(root.t * 3.7) * Math.sin(root.t * 1.9 + 1));
        }
    }

    ShaderEffect {
        id: fx
        anchors.fill: parent
        fragmentShader: Qt.resolvedUrl("shaders/orb.frag.qsb")
        property real time: 0
        property real spinA: 0
        property real swirl: 0
        property real ring: 0
        property real wave: 0
        property real ripple: 0
        property real scaleK: 0.88
        property real alphaK: 0.6
        property real breathe: 1
        property real level: 0
        property real env: 0.6
        property real count: Math.min(240, root.dots)
        property real px: 2 / Math.max(1, Math.min(width, height))
        property color dotColor: root.dotColor
    }
}
