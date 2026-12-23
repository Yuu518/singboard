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
uniform float uContrast;
uniform sampler2D uWallpaper;
out vec4 fragColor;

float squircleSdf(vec2 local, vec2 halfSize, float radiusVal, float n, out vec2 grad) {
  float r = min(radiusVal, min(halfSize.x, halfSize.y));
  vec2 s = vec2(local.x < 0.0 ? -1.0 : 1.0, local.y < 0.0 ? -1.0 : 1.0);
  vec2 a = abs(local);
  vec2 q = a - (halfSize - r);
  if (q.x > 0.0 && q.y > 0.0 && r > 0.001) {
    if (n <= 2.01) {
      float dLen = length(q);
      grad = (q / max(dLen, 0.0001)) * s;
      return dLen - r;
    }
    vec2 p = max(q / r, vec2(0.0001));
    float px = pow(p.x, n);
    float py = pow(p.y, n);
    float k = pow(px + py, 1.0 / n);
    vec2 g = vec2(pow(p.x, n - 1.0), pow(p.y, n - 1.0));
    float gLen = max(length(g), 0.0001);
    float denom = max(gLen * pow(max(k, 0.0001), 1.0 - n), 0.0001);
    grad = (g / gLen) * s;
    return (k - 1.0) * r / denom;
  }
  if (q.x >= q.y) {
    grad = vec2(s.x, 0.0);
    return q.x - r;
  }
  grad = vec2(0.0, s.y);
  return q.y - r;
}

vec3 glassInterior(vec3 color, float dm, float edge) {
  float luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
  float weight = uContrast * (1.0 - 0.8 * edge);
  color += max(weight, 0.0) * (1.0 - luma) * (1.0 - color);
  color -= max(-weight, 0.0) * luma * color;
  return color * mix(1.0, 0.94, dm);
}

void main() {
  vec2 pos = FlutterFragCoord().xy;
  vec2 halfSize = max(uSize * 0.5, vec2(1.0));
  vec2 local = pos - halfSize;
  float minHalf = max(min(halfSize.x, halfSize.y), 1.0);
  float r = min(uRadius, minHalf);
  float rim = max(uRim, 1.0);
  float causticDecay = clamp(rim * 0.24, 2.2, 4.8);
  float specLimit = uSpecular > 0.001 ? max(rim, causticDecay * 7.5) : rim;
  float boxMargin = min(halfSize.x - abs(local.x), halfSize.y - abs(local.y));
  vec2 safeCover = max(uCoverSize, vec2(1.0));
  float dm = clamp(uDark, 0.0, 1.0);

  vec2 normalized = local / halfSize;
  vec2 dome = normalized * (0.035 + 0.025 * normalized * normalized) * uAmount;

  if (boxMargin > max(r, specLimit)) {
    vec2 uv = clamp((pos - dome - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
    vec4 base = texture(uWallpaper, uv);
    fragColor = vec4(glassInterior(base.rgb, dm, 0.0), base.a);
  } else {
    float n = 2.0;
    vec2 sdfNormal;
    float dist = squircleSdf(local, halfSize, r, n, sdfNormal);
    float edgeDist = max(-dist, 0.0);
    float t = clamp(1.0 - edgeDist / rim, 0.0, 1.0);

    vec2 normal = sdfNormal;
    float bend = 0.0;
    if (t > 0.0001) {
      float bevelR = min(max(r, rim), minHalf);
      vec2 bevelNormal;
      squircleSdf(local, halfSize, bevelR, 2.0, bevelNormal);
      normal = normalize(mix(bevelNormal, sdfNormal, t * t));
      float curvature = abs(normal.x * normal.y) * 2.0;
      bend = t * t * (2.0 - t) * (0.82 + 0.18 * curvature);
    }
    vec2 offset = -normal * (uAmount * bend) - dome;
    vec2 uvG = clamp((pos + offset - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
    vec4 green = texture(uWallpaper, uvG);
    vec3 rgb = green.rgb;

    if (uSpread > 0.001 && t > 0.18) {
      float disp = uSpread * smoothstep(0.18, 1.0, t);
      vec2 dispDelta = offset * disp;
      if (dot(dispDelta, dispDelta) > 0.0625) {
        vec2 uvR = clamp((pos + offset - dispDelta - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
        vec2 uvB = clamp((pos + offset + dispDelta - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
        rgb = vec3(texture(uWallpaper, uvR).r, green.g, texture(uWallpaper, uvB).b);
      }
    }

    vec3 envRgb = rgb;
    rgb = glassInterior(rgb, dm, t * t);
    if (uSpecular > 0.001) {
      if (t > 0.0001 || edgeDist < causticDecay * 7.5) {
        vec2 keyDir = normalize(vec2(-0.62, -0.78));
        vec2 posDir = local / max(halfSize, vec2(1.0));
        float posLen = length(posDir);
        vec2 radialDir = posLen > 0.001 ? (posDir / posLen) : vec2(0.0, -1.0);
        vec2 edgeDir = normalize(mix(normal, radialDir, 0.48));
        float key = pow(max(dot(edgeDir, keyDir), 0.0001), mix(2.2, 2.4, dm));
        float bounce = pow(max(dot(edgeDir, -keyDir), 0.0001), mix(2.8, 2.6, dm)) * mix(0.42, 0.50, dm);
        float glint = key * key * key + 0.65 * bounce * bounce;
        float directional = 0.72 * (key + bounce) + 0.42 * glint;
        float rimDecay = clamp(rim * mix(0.055, 0.048, dm), mix(0.85, 0.82, dm), mix(1.30, 1.25, dm));
        float rimLine = exp(-edgeDist / rimDecay);
        float caustic = exp(-edgeDist / causticDecay) * smoothstep(0.0, 0.25, t);

        float envLuma = dot(envRgb, vec3(0.2126, 0.7152, 0.0722));
        float lightEnvScale = mix(0.68, 1.05, smoothstep(0.06, 0.65, envLuma));
        float darkEnvScale = mix(0.76, 1.12, smoothstep(0.03, 0.48, envLuma));
        float envScale = mix(lightEnvScale, darkEnvScale, dm);
        vec3 lightSpecTint = mix(vec3(1.0), clamp(envRgb * 1.18 + 0.18, 0.0, 1.0), 0.36);
        vec3 darkSpecTint = mix(vec3(0.90, 0.95, 1.0), clamp(envRgb * 1.38 + 0.24, 0.0, 1.0), 0.50);
        vec3 specTint = mix(lightSpecTint, darkSpecTint, dm);
        float lineAmp = mix(0.38, 0.40, dm) * envScale;
        float causticAmp = mix(0.09, 0.075, dm) * envScale;
        float fresnel = dm * pow(t, 3.2) * (0.16 + 0.84 * directional) * 0.085 * envScale;
        float shoulder = smoothstep(0.40, 0.85, t) * (1.0 - rimLine);
        rgb *= 1.0 - uSpecular * shoulder * (1.0 - key) * 0.075;
        float lift = uSpecular * (
          rimLine * (mix(0.14, 0.10, dm) + mix(0.86, 0.90, dm) * directional) * lineAmp +
          caustic * (0.08 + 0.92 * directional) * causticAmp +
          fresnel
        ) * green.a;
        rgb = clamp(rgb + specTint * lift * (1.0 - rgb * mix(0.35, 0.24, dm)), 0.0, 1.0);
      }
    }

    fragColor = vec4(rgb, green.a);
  }
}
