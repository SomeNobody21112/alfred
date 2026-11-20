import QtQuick
import qs.services

/**
 * Alfred's dot sphere. Each state has its own motion, blended smoothly:
 *  asleep        slow drift, breathing, dimmed
 *  sleeping      deep sleep: barely turning, dim, slow breath
 *  listening     steady spin, surface ripples with your voice level
 *  thinking      contracts and swirls (equator spins faster than the poles)
 *  synthesising  dots gather into a spinning ring as the words form
 *  speaking      speech-like waves roll from pole to pole
 */
Canvas {
    id: root
    property string mode: Alfred.mode
    property real voice: Alfred.voiceLevel
    property int dots: 180
    property color dotColor: "#ff2a3d"
    property bool running: visible
    renderTarget: Canvas.FramebufferObject

    readonly property var targets: ({
        "offline":      { spin: 0.10, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.80, alpha: 0.25, breathe: 0.5 },
        "asleep":       { spin: 0.22, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.86, alpha: 0.55, breathe: 1 },
        "sleeping":     { spin: 0.06, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.78, alpha: 0.30, breathe: 0.6 },
        "muted":        { spin: 0.00, swirl: 0, ring: 0, wave: 0, ripple: 0, scale: 0.74, alpha: 0.18, breathe: 0 },
        "listening":    { spin: 0.55, swirl: 0, ring: 0, wave: 0, ripple: 1, scale: 0.94, alpha: 1.00, breathe: 0.3 },
        "thinking":     { spin: 1.40, swirl: 1, ring: 0, wave: 0, ripple: 0, scale: 0.80, alpha: 0.95, breathe: 0 },
        "synthesising": { spin: 1.10, swirl: 0.3, ring: 1, wave: 0, ripple: 0, scale: 0.92, alpha: 1.00, breathe: 0 },
        "speaking":     { spin: 0.65, swirl: 0, ring: 0, wave: 1, ripple: 0, scale: 0.92, alpha: 1.00, breathe: 0 },
    })
    property var cur: Object.assign({}, targets["asleep"])
    property var pts: []
    property real t: 0
    property real spinA: 0
    property real swirlA: 0
    property real lvl: 0

    Component.onCompleted: {
        // Fibonacci sphere: evenly spread dots.
        const out = [], golden = Math.PI * (3 - Math.sqrt(5));
        for (let i = 0; i < dots; i++) {
            const y = 1 - (i / (dots - 1)) * 2, r = Math.sqrt(1 - y * y), th = golden * i;
            out.push([Math.cos(th) * r, y, Math.sin(th) * r]);
        }
        pts = out;
    }

    FrameAnimation {
        running: root.running
        onTriggered: {
            const dt = Math.min(frameTime, 0.05);
            root.t += dt;
            const tg = root.targets[root.mode] || root.targets["asleep"], k = 1 - Math.pow(0.02, dt);
            for (const key in tg) root.cur[key] += (tg[key] - root.cur[key]) * k;
            root.spinA += root.cur.spin * dt;
            root.swirlA += root.cur.swirl * dt * 2.6;
            root.lvl += (root.voice - root.lvl) * (1 - Math.pow(0.001, dt));
            root.requestPaint();
        }
    }

    onPaint: {
        const ctx = getContext("2d");
        ctx.reset();
        const w = width, h = height, cx = w / 2, cy = h / 2, R = Math.min(w, h) * 0.36;
        const c = cur, t = root.t, tilt = 0.38, ct = Math.cos(tilt), st = Math.sin(tilt);
        // Speech-like loudness envelope for the speaking waves.
        const env = 0.55 + 0.45 * Math.abs(Math.sin(t * 3.7) * Math.sin(t * 1.9 + 1));
        const dotR = Math.max(1.2, R * 0.045);
        const rgb = [dotColor.r * 255, dotColor.g * 255, dotColor.b * 255].map(Math.round).join(",");
        const list = [];
        for (let i = 0; i < pts.length; i++) {
            let [x, y, z] = pts[i];
            const y0 = y;
            // synthesising: pull dots onto the equator ring
            const rr = Math.hypot(x, z) || 1e-6;
            x += (x / rr - x) * c.ring; z += (z / rr - z) * c.ring; y *= 1 - c.ring * 0.9;
            // spin, with differential swirl while thinking
            const a = spinA + swirlA * (1 - Math.abs(y0)) + c.ring * i * 0.002;
            const xr = x * Math.cos(a) + z * Math.sin(a), zr = -x * Math.sin(a) + z * Math.cos(a);
            const yt = y * ct - zr * st, zt = y * st + zr * ct;
            const r = c.scale * (1
                + c.breathe * 0.04 * Math.sin(t * 1.3)
                + c.ripple * (0.04 + lvl * 0.42) * (0.5 + 0.5 * Math.sin(7 * y0 + t * 9 + i * 0.7))
                + c.wave * 0.17 * env * Math.sin(t * 11 - y0 * 6)
                + c.ring * 0.05 * Math.sin(t * 6 + i * 0.35));
            list.push([cx + R * r * xr, cy + R * r * yt, (zt + 1) / 2]);
        }
        list.sort((p, q) => p[2] - q[2]);  // back to front
        for (const [px, py, d] of list) {
            const al = c.alpha * (0.18 + 0.82 * d), s = dotR * (0.45 + 0.75 * d);
            if (d > 0.6) {  // soft glow on the front dots
                ctx.fillStyle = `rgba(${rgb},${al * 0.18})`;
                ctx.beginPath(); ctx.arc(px, py, s * 2.6, 0, Math.PI * 2); ctx.fill();
            }
            ctx.fillStyle = `rgba(${rgb},${al})`;
            ctx.beginPath(); ctx.arc(px, py, s, 0, Math.PI * 2); ctx.fill();
        }
    }
}
