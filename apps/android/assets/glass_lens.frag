#include <flutter/runtime_effect.glsl>

uniform vec2 imageSize;
uniform float density;
uniform float radius;
uniform float rim;
uniform float amount;
uniform float spread;
uniform float depth;
uniform float specular;
uniform float dark;
uniform float lightShift;
uniform sampler2D backdrop;
out vec4 fragColor;

vec2 texcoord(vec2 point) {
  vec2 safeSize = max(imageSize, vec2(1.0));
  vec2 uv = clamp(point / safeSize, vec2(0.0), vec2(1.0));
#ifdef IMPELLER_TARGET_OPENGLES
  uv.y = 1.0 - uv.y;
#endif
  return uv;
}

void main() {
  vec2 pos = FlutterFragCoord().xy;
  vec2 safeSize = max(imageSize, vec2(1.0));
  float safeDensity = max(density, 0.0001);
  float safeRim = max(rim, 0.0001);
  vec2 halfSize = safeSize * 0.5 / safeDensity;
  vec2 local = pos / safeDensity - halfSize;
  float minHalf = max(min(halfSize.x, halfSize.y), 1.0);
  float r = min(radius, minHalf);
  vec2 q = abs(local) - halfSize + r;
  float distance = min(length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r, 0.0);
  float t = clamp(1.0 + distance / safeRim, 0.0, 1.0);
  float bevelR = min(max(r, safeRim), minHalf);
  vec2 dq = abs(local) - halfSize + bevelR;
  vec2 outward = max(dq, 0.0);
  if (length(outward) < 0.0001) {
    outward = dq.x >= dq.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0);
  }
  vec2 side = vec2(local.x < 0.0 ? -1.0 : 1.0, local.y < 0.0 ? -1.0 : 1.0);
  vec2 rimNormal = normalize(outward) * side;
  vec2 refractDir = rimNormal + depth * local / max(length(local), 0.0001);
  float bend = t * t * (0.55 + 0.45 * t * t);
  vec2 dome = depth * 0.14 * (local / minHalf);
  vec2 offset = (-refractDir / max(length(refractDir), 0.0001) * bend - dome) * safeDensity * amount;
  vec4 green = texture(backdrop, texcoord(pos + offset));
  vec3 rgb = green.rgb;
  if (spread > 0.001 && (t > 0.01 || depth > 0.01)) {
    rgb = vec3(
      texture(backdrop, texcoord(pos + offset * (1.0 - spread))).r,
      green.g,
      texture(backdrop, texcoord(pos + offset * (1.0 + spread))).b
    );
  }
  if (specular > 0.001) {
    vec2 keyDir = normalize(vec2(-0.62 + clamp(lightShift, -1.0, 1.0) * 0.35, -0.78));
    float key = pow(max(dot(rimNormal, keyDir), 0.0), 2.2);
    float bounce = pow(max(dot(rimNormal, -keyDir), 0.0), 3.0) * 0.48;
    float edgeDist = -distance;
    float caustic = exp(-edgeDist / max(safeRim * 0.42, 2.5)) * (0.14 + 0.86 * (key + bounce)) * smoothstep(0.0, 0.2, t);
    float lift = specular * caustic * (dark > 0.5 ? 0.24 : 0.30) * green.a;
    rgb = clamp(rgb + vec3(lift) * (1.0 - rgb * 0.35), 0.0, 1.0);
  }
  fragColor = vec4(rgb, green.a);
}
