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
uniform float uDensity;
uniform float uLight;
uniform float uDepth;
uniform vec4 uWash;
uniform float uSquircleN;
uniform float uClarity;
uniform float uControl;
uniform sampler2D uWallpaper;
uniform sampler2D uClear;
out vec4 fragColor;

vec3 glassReflection(vec2 offset) {
  vec2 uv = (FlutterFragCoord().xy + offset - uCoverOrigin) / max(uCoverSize, vec2(1.0));
  return texture(uWallpaper, clamp(uv, vec2(0.0), vec2(1.0))).rgb;
}

#include "glass_material.glsl"

vec3 sampleGlass(vec2 uv, out vec3 ambient) {
  vec3 soft = texture(uWallpaper, uv).rgb;
  vec3 clear = texture(uClear, uv).rgb;
  float detail = smoothstep(0.035, 0.25, abs(dot(clear - soft, glassLuma)));
  ambient = soft;
  vec2 stepSize = (2.2 + 8.0 * uWash.a * uWash.a) / max(uCoverSize, vec2(1.0));
  if (detail > 0.01 && uClarity < 1.0) {
    vec3 wide = texture(uWallpaper, uv + stepSize).rgb
        + texture(uWallpaper, uv - stepSize).rgb
        + texture(uWallpaper, uv + vec2(stepSize.x, -stepSize.y)).rgb
        + texture(uWallpaper, uv + vec2(-stepSize.x, stepSize.y)).rgb;
    ambient = mix(soft, wide * 0.25, detail);
    soft = mix(soft, ambient, 0.50 * (1.0 - uClarity));
  }
  return mix(soft, clear, 0.82 * uClarity);
}

void main() {
  vec2 pos = FlutterFragCoord().xy;
  vec2 halfSize = max(uSize * 0.5, vec2(1.0));
  vec2 local = pos - halfSize;
  float minHalf = max(min(halfSize.x, halfSize.y), 1.0);
  float r = min(uRadius, minHalf);
  float rim = max(uRim, 1.0);
  float boxMargin = min(halfSize.x - abs(local.x), halfSize.y - abs(local.y));
  vec2 safeCover = max(uCoverSize, vec2(1.0));
  float dm = clamp(uDark, 0.0, 1.0);

  vec2 normalized = local / halfSize;
  vec2 dome = normalized * (0.025 + 0.14 * uDepth + 0.025 * normalized * normalized) * uAmount;

  vec3 ambient;
  if (boxMargin > max(r, rim)) {
    vec2 uv = clamp((pos - dome - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
    vec3 rgb = sampleGlass(uv, ambient);
    fragColor = vec4(glassSurface(rgb, ambient, uWash, uContrast, dm, uControl, uClarity), 1.0);
  } else {
    vec2 sdfNormal;
    float dist = squircleSdf(local, halfSize, r, uSquircleN, sdfNormal);
    float edgeDist = max(-dist, 0.0);
    float t = clamp(1.0 - edgeDist / rim, 0.0, 1.0);

    vec2 normal = sdfNormal;
    float bend = 0.0;
    if (t > 0.0001) {
      normal = glassRimNormal(local, halfSize, r, rim, uSquircleN, t, sdfNormal);
      bend = glassBend(t, normal, uClarity);
    }
    bool panel = uControl < 0.5 || uSquircleN > 2.01;
    float refraction = smoothstep(0.0, panel ? 0.27 : 0.20, 1.0 - t);
    vec2 offset = (-normal * (uAmount * bend) - dome) * refraction;
    vec2 uvG = clamp((pos + offset - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
    vec3 rgb = sampleGlass(uvG, ambient);

    if (uSpread > 0.001 && t > 0.18) {
      float disp = uSpread * smoothstep(0.18, 1.0, t);
      vec2 dispDelta = offset * disp;
      if (dot(dispDelta, dispDelta) * uDensity * uDensity > 0.0625) {
        vec2 uvR = clamp((pos + offset - dispDelta - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
        vec2 uvB = clamp((pos + offset + dispDelta - uCoverOrigin) / safeCover, vec2(0.0), vec2(1.0));
        vec2 dispersed = vec2(texture(uWallpaper, uvR).r, texture(uWallpaper, uvB).b);
        if (uClarity > 0.0) {
          dispersed = mix(dispersed, vec2(texture(uClear, uvR).r, texture(uClear, uvB).b), 0.82 * uClarity);
        }
        rgb.rb = mix(rgb.rb, dispersed, smoothstep(0.18, 0.85, t));
      }
    }

    vec3 envRgb = rgb;
    rgb = glassSurface(rgb, ambient, uWash, uContrast, dm, uControl, uClarity);
    rgb = glassHighlights(rgb, envRgb, normal, rim, edgeDist, t, halfSize, r,
        vec2(-0.62 + clamp(uLight, -1.0, 1.0) * 0.24, -0.78), 0.0, uSpecular, dm);
    fragColor = vec4(rgb, 1.0);
  }
}
