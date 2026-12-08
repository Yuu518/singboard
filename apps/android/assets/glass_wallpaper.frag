#include <flutter/runtime_effect.glsl>

uniform vec2 uSize;
uniform vec2 uCoverOrigin;
uniform vec2 uCoverSize;
uniform float uRadius;
uniform float uRim;
uniform float uAmount;
uniform float uSpread;
uniform float uSpecular;
uniform float uDark;
uniform sampler2D uWallpaper;
out vec4 fragColor;

void main() {
  vec2 pos = FlutterFragCoord().xy;
  vec2 halfSize = max(uSize * 0.5, vec2(1.0));
  vec2 local = pos - halfSize;
  float minHalf = min(halfSize.x, halfSize.y);
  float r = min(uRadius, minHalf);
  vec2 q = abs(local) - halfSize + r;
  float dist = min(length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r, 0.0);
  float rim = max(uRim, 1.0);
  float t = clamp(1.0 + dist / rim, 0.0, 1.0);
  float bevelR = min(max(r, rim), minHalf);
  vec2 dq = abs(local) - halfSize + bevelR;
  vec2 outward = max(dq, 0.0);
  if (length(outward) < 0.0001) {
    outward = dq.x >= dq.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
  }
  vec2 side = vec2(local.x < 0.0 ? -1.0 : 1.0, local.y < 0.0 ? -1.0 : 1.0);
  vec2 normal = normalize(outward) * side;
  float bend = t * t * (0.55 + 0.45 * t * t);
  vec2 offset = -normal * (uAmount * bend);
  vec2 safeCover = max(uCoverSize, vec2(1.0));
  vec2 uvG = clamp((pos + offset - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
  vec4 green = texture(uWallpaper, uvG);
  vec3 rgb = green.rgb;
  if (uSpread > 0.001 && t > 0.01) {
    vec2 uvR = clamp((pos + offset * (1.0 - uSpread) - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
    vec2 uvB = clamp((pos + offset * (1.0 + uSpread) - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
    rgb = vec3(texture(uWallpaper, uvR).r, green.g, texture(uWallpaper, uvB).b);
  }
  if (uSpecular > 0.001) {
    vec2 keyDir = normalize(vec2(-0.62, -0.78));
    float key = pow(max(dot(normal, keyDir), 0.0), 2.2);
    float bounce = pow(max(dot(normal, -keyDir), 0.0), 3.0) * 0.45;
    float edgeDist = -dist;
    float caustic = exp(-edgeDist / max(rim * 0.45, 2.5)) * (0.14 + 0.86 * (key + bounce)) * smoothstep(0.0, 0.2, t);
    float lift = uSpecular * caustic * (uDark > 0.5 ? 0.22 : 0.28) * green.a;
    rgb = clamp(rgb + vec3(lift) * (1.0 - rgb * 0.35), 0.0, 1.0);
  }
  fragColor = vec4(rgb, green.a);
}
