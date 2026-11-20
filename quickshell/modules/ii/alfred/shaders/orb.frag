#version 440
// Alfred's dot sphere, drawn on the GPU. Every pixel sums the light of all
// dots, so overlaps glow instead of stacking, and nothing is sorted or drawn
// on the CPU. All motion is a smooth field over the sphere: neighbouring dots
// always move together and never cross. Compile: qsb --qt6 -o orb.frag.qsb orb.frag
layout(location = 0) in vec2 qt_TexCoord0;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float time;     // seconds
    float spinA;    // accumulated spin angle
    float swirl;    // 0..1 thinking: the equator sways ahead of the poles and back (bounded)
    float ring;     // 0..1 synthesising: a band of light sweeps over the sphere
    float wave;     // 0..1 speech waves pole to pole (speaking)
    float ripple;   // 0..1 surface ripples with the voice (listening)
    float scaleK;   // sphere radius factor
    float alphaK;   // overall brightness
    float breathe;  // 0..1 slow breathing
    float level;    // 0..1 smoothed voice level
    float env;      // speech loudness envelope
    float count;    // number of dots (<= 240)
    float px;       // one pixel in the -1..1 square
    vec4 dotColor;
};

const float GOLDEN = 2.39996323;
const float TILT = 0.38;

void main() {
    vec2 p = (qt_TexCoord0 - 0.5) * 2.0;
    if (dot(p, p) > 1.0) { fragColor = vec4(0.0); return; }
    const float R = 0.70;
    float dotR = max(1.3 * px, R * 0.042);
    float ct = cos(TILT), st = sin(TILT);
    float acc = 0.0;
    for (int i = 0; i < 240; i++) {
        float fi = float(i);
        if (fi >= count) break;
        // Fibonacci sphere: evenly spread directions
        float y0 = 1.0 - (fi + 0.5) / count * 2.0;
        float r0 = sqrt(max(0.0, 1.0 - y0 * y0));
        float th = GOLDEN * fi;
        vec3 d0 = vec3(cos(th) * r0, y0, sin(th) * r0);
        vec3 d = d0;
        // Bounded sway, so the shear always unwinds and never leaves stripes behind.
        float a = spinA + swirl * 0.55 * sin(time * 2.4) * (1.0 - y0 * y0);
        float ca = cos(a), sa = sin(a);
        vec3 q = vec3(d.x * ca + d.z * sa, d.y, -d.x * sa + d.z * ca);
        float yt = q.y * ct - q.z * st;
        float zt = q.y * st + q.z * ct;
        float rad = scaleK * (1.0
            + breathe * 0.035 * sin(time * 1.3)
            + ripple * (0.02 + level * 0.20) * sin(3.0 * d0.y + 2.0 * d0.x + time * 5.0)
                     * (0.6 + 0.4 * sin(2.0 * d0.z - time * 3.0))
            + wave * 0.10 * env * sin(time * 9.0 - y0 * 4.0)
            + swirl * 0.03 * sin(time * 3.1));
        vec2 sp = R * rad * vec2(q.x, yt);
        float depth = (zt + 1.0) * 0.5;               // 0 back, 1 front
        float s = dotR * (0.45 + 0.75 * depth);
        float dist = length(p - sp);
        float core = 1.0 - smoothstep(s - px, s + px, dist);
        float glow = exp(-dist * dist / (s * s * 7.0)) * 0.16 * depth * depth;
        float band = exp(-pow(yt - 0.85 * sin(time * 2.6), 2.0) / 0.03);   // synthesising sweep
        acc += (core + glow) * (0.12 + 0.88 * depth * depth) * (1.0 + ring * (1.6 * band - 0.35));
    }
    float A = clamp(acc * alphaK, 0.0, 1.0);
    fragColor = vec4(dotColor.rgb * A, A) * qt_Opacity;
}
