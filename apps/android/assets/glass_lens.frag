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
uniform float blurSigma;
uniform float saturation;
uniform float squircleN;
uniform vec2 widgetOrigin;
uniform vec2 widgetSize;
uniform float contrast;
uniform vec4 wash;
uniform float clarity;
uniform sampler2D backdrop;
out vec4 fragColor;

vec2 texcoord(vec2 point, vec2 safeSize) {
  vec2 clamped = clamp(point, vec2(1.0), max(safeSize - vec2(1.0), vec2(1.0)));
  vec2 uv = clamped / safeSize;
#if defined(IMPELLER_TARGET_OPENGLES) && !defined(IMPELLER_OPENGLES_UNFLIPPED_DEPRECATED)
  uv.y = 1.0 - uv.y;
#endif
  return uv;
}

vec3 glassReflection(vec2 offset) {
  vec2 pos = FlutterFragCoord().xy + offset * density;
  return texture(backdrop, texcoord(pos, max(imageSize, vec2(1.0)))).rgb;
}

#include "glass_material.glsl"

vec4 sampleBackdropBlur(vec2 pxPos, vec2 safeSize, float sigmaPx) {
  vec4 c0 = texture(backdrop, texcoord(pxPos, safeSize));
  if (sigmaPx <= 0.35) {
    return c0;
  }
  if (sigmaPx <= 1.15) {
    float r = sigmaPx * 0.78;
    vec4 acc = c0 * 0.36;
    acc += texture(backdrop, texcoord(pxPos + vec2(0.9239, 0.3827) * r, safeSize)) * 0.16;
    acc += texture(backdrop, texcoord(pxPos + vec2(-0.3827, 0.9239) * r, safeSize)) * 0.16;
    acc += texture(backdrop, texcoord(pxPos + vec2(-0.9239, -0.3827) * r, safeSize)) * 0.16;
    acc += texture(backdrop, texcoord(pxPos + vec2(0.3827, -0.9239) * r, safeSize)) * 0.16;
    return acc;
  }
  vec4 acc = c0 * 0.24;
  float wsum = 0.24;
  float r1 = sigmaPx * 0.72;
  float r2 = sigmaPx * 1.48;

  acc += texture(backdrop, texcoord(pxPos + vec2(0.9239, 0.3827) * r1, safeSize)) * 0.11;
  acc += texture(backdrop, texcoord(pxPos + vec2(-0.3827, 0.9239) * r1, safeSize)) * 0.11;
  acc += texture(backdrop, texcoord(pxPos + vec2(-0.9239, -0.3827) * r1, safeSize)) * 0.11;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.3827, -0.9239) * r1, safeSize)) * 0.11;
  wsum += 0.44;

  acc += texture(backdrop, texcoord(pxPos + vec2(1.0, 0.0) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.7071, 0.7071) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.0, 1.0) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(-0.7071, 0.7071) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(-1.0, 0.0) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(-0.7071, -0.7071) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.0, -1.0) * r2, safeSize)) * 0.04;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.7071, -0.7071) * r2, safeSize)) * 0.04;
  wsum += 0.32;

  vec4 average = acc / wsum;
  float detail = abs(dot(c0.rgb - average.rgb, glassLuma));
  float scatter = 0.24 * detail / (detail + 0.10);
  return average + (average - c0) * scatter;
}

vec4 sampleBackdropDisp(vec2 pxPos, vec2 safeSize, float sigmaPx) {
  vec4 c0 = texture(backdrop, texcoord(pxPos, safeSize));
  if (sigmaPx <= 2.8) {
    return c0;
  }
  float r = sigmaPx * 0.78;
  vec4 acc = c0 * 0.36;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.9239, 0.3827) * r, safeSize)) * 0.16;
  acc += texture(backdrop, texcoord(pxPos + vec2(-0.3827, 0.9239) * r, safeSize)) * 0.16;
  acc += texture(backdrop, texcoord(pxPos + vec2(-0.9239, -0.3827) * r, safeSize)) * 0.16;
  acc += texture(backdrop, texcoord(pxPos + vec2(0.3827, -0.9239) * r, safeSize)) * 0.16;
  return acc;
}

void main() {
  vec2 pos = FlutterFragCoord().xy;
  vec2 safeSize = max(imageSize, vec2(1.0));
  float safeDensity = max(density, 0.0001);
  float safeRim = max(rim, 1.0);
  bool hasBounds = widgetSize.x > 0.5 && widgetSize.y > 0.5;
  vec2 effSize = hasBounds ? widgetSize : safeSize;
  vec2 effOrigin = vec2(0.0);
  if (hasBounds) {
    bool isTightLocalLayer = safeSize.x <= widgetSize.x + 8.0 &&
        safeSize.y <= widgetSize.y + 8.0 &&
        (widgetOrigin.x > 8.0 || widgetOrigin.y > 8.0);
    effOrigin = isTightLocalLayer
        ? max((safeSize - widgetSize) * 0.5, vec2(0.0))
        : widgetOrigin;
  }
  vec2 halfSize = effSize * 0.5 / safeDensity;
  vec2 local = (pos - effOrigin) / safeDensity - halfSize;
  float minHalf = max(min(halfSize.x, halfSize.y), 1.0);
  safeRim = min(safeRim, minHalf * 0.85);
  float r = min(radius, minHalf);
  float n = r < minHalf ? clamp(squircleN, 2.0, 6.0) : 2.0;

  vec2 sdfNormal;
  float dist = squircleSdf(local, halfSize, r, n, sdfNormal);
  float edgeDist = max(-dist, 0.0);
  float t = clamp(1.0 - edgeDist / safeRim, 0.0, 1.0);

  vec2 rimNormal = sdfNormal;
  float bend = 0.0;
  if (t > 0.0001) {
    rimNormal = glassRimNormal(local, halfSize, r, safeRim, n, t, sdfNormal);
    bend = glassBend(t, rimNormal, clarity);
  }

  float loupe = smoothstep(0.45, 1.0, depth);
  vec2 unitPos = local / max(halfSize, vec2(1.0));
  vec2 dome = unitPos * (0.025 + depth * 0.14 + 0.14 * loupe
      + (0.025 + loupe * 0.08) * unitPos * unitPos);
  float dm = clamp(dark, 0.0, 1.0);
  float refraction = smoothstep(0.0, n > 2.01 ? 0.27 : 0.20, 1.0 - t);
  vec2 offset = (-rimNormal * bend - dome) * safeDensity * amount * refraction;

  float effBlurPx = max(blurSigma, 0.0) * safeDensity;
  vec4 baseSample = sampleBackdropBlur(pos + offset, safeSize, effBlurPx);
  vec3 rgb = baseSample.rgb;

  if (spread > 0.001 && t > 0.18) {
    float disp = spread * smoothstep(0.18, 1.0, t);
    vec2 dispDelta = offset * disp;
    if (dot(dispDelta, dispDelta) > 0.0625) {
      float dispBlur = effBlurPx * 0.55;
      float rCh = sampleBackdropDisp(pos + offset - dispDelta, safeSize, dispBlur).r;
      float bCh = sampleBackdropDisp(pos + offset + dispDelta, safeSize, dispBlur).b;
      rgb = vec3(rCh, rgb.g, bCh);
    }
  }

  float luma = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
  rgb = clamp(mix(vec3(luma), rgb, max(saturation, 0.0)), 0.0, 1.0);
  vec3 envRgb = rgb;

  rgb = glassSurface(envRgb, baseSample.rgb, wash, contrast, dm, 1.0, clarity);
  rgb = glassHighlights(rgb, envRgb, rimNormal, safeRim, edgeDist, t, halfSize, r,
      vec2(-0.62 + clamp(lightShift, -1.0, 1.0) * 0.24, -0.78), loupe, specular * baseSample.a, dm);
  fragColor = vec4(rgb, baseSample.a);
}
