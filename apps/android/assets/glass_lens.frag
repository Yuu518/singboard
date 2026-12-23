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

  return acc / wsum;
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
  float r = min(radius, minHalf);
  float n = clamp(squircleN, 2.0, 6.0);

  vec2 sdfNormal;
  float dist = squircleSdf(local, halfSize, r, n, sdfNormal);
  float edgeDist = max(-dist, 0.0);
  float t = clamp(1.0 - edgeDist / safeRim, 0.0, 1.0);

  vec2 rimNormal = sdfNormal;
  float bend = 0.0;
  if (t > 0.0001) {
    float bevelR = min(max(r, safeRim), minHalf);
    vec2 bevelNormal;
    squircleSdf(local, halfSize, bevelR, min(n, 3.2), bevelNormal);
    rimNormal = normalize(mix(bevelNormal, sdfNormal, t * t));
    float curvature = abs(rimNormal.x * rimNormal.y) * 2.0;
    bend = t * t * (2.0 - t) * (0.82 + 0.18 * curvature);
  }

  float loupe = smoothstep(0.45, 1.0, depth);
  vec2 unitPos = local / max(halfSize, vec2(1.0));
  vec2 dome = unitPos * (0.025 + depth * 0.14 + 0.14 * loupe
      + (0.025 + loupe * 0.08) * unitPos * unitPos);
  vec2 offset = (-rimNormal * bend - dome) * safeDensity * amount;

  float effBlurPx = max(blurSigma, 0.0) * safeDensity * mix(1.0, 0.35, t * t);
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

  float dm = clamp(dark, 0.0, 1.0);
  float weight = contrast * (1.0 - 0.8 * t * t);
  rgb += max(weight, 0.0) * (1.0 - luma) * (1.0 - rgb);
  rgb -= max(-weight, 0.0) * luma * rgb;
  rgb *= mix(1.0, mix(0.94, 0.98, loupe), dm);

  if (specular > 0.001) {
    float causticDecay = clamp(safeRim * 0.24, 2.2, 4.8);
    if (t > 0.0001 || edgeDist < causticDecay * 7.5) {
      vec2 keyDir = normalize(vec2(-0.62 + clamp(lightShift, -1.0, 1.0) * 0.24, -0.78));
      vec2 posDir = local / max(halfSize, vec2(1.0));
      float posLen = length(posDir);
      vec2 radialDir = posLen > 0.001 ? (posDir / posLen) : vec2(0.0, -1.0);
      vec2 edgeDir = normalize(mix(rimNormal, radialDir, 0.48));
      float key = pow(max(dot(edgeDir, keyDir), 0.0001), mix(2.2, 2.4, dm));
      float bounce = pow(max(dot(edgeDir, -keyDir), 0.0001), mix(2.8, 2.6, dm)) * mix(0.42, 0.50, dm);
      float glint = key * key * key + 0.65 * bounce * bounce;
      float directional = 0.72 * (key + bounce) + 0.42 * glint;
      float rimDecay = clamp(safeRim * mix(0.055, 0.048, dm), mix(0.85, 0.82, dm), mix(1.30, 1.25, dm));
      float rimLine = exp(-edgeDist / rimDecay);
      float caustic = exp(-edgeDist / causticDecay) * smoothstep(0.0, 0.25, t);

      float envLuma = dot(envRgb, vec3(0.2126, 0.7152, 0.0722));
      float lightEnvScale = mix(0.68, 1.05, smoothstep(0.06, 0.65, envLuma));
      float darkEnvScale = mix(0.76, 1.12, smoothstep(0.03, 0.48, envLuma));
      float envScale = mix(lightEnvScale, darkEnvScale, dm);
      vec3 lightSpecTint = mix(vec3(1.0), clamp(envRgb * 1.18 + 0.18, 0.0, 1.0), 0.36);
      vec3 darkSpecTint = mix(vec3(0.90, 0.95, 1.0), clamp(envRgb * 1.38 + 0.24, 0.0, 1.0), 0.50);
      vec3 specTint = mix(lightSpecTint, darkSpecTint, dm);
      float loupeBoost = 1.0 + 0.35 * loupe;
      float lineAmp = mix(0.40, 0.44, dm) * envScale * loupeBoost;
      float causticAmp = mix(0.095, 0.082, dm) * envScale * loupeBoost;
      float fresnel = dm * pow(t, 3.2) * (0.16 + 0.84 * directional) * 0.095 * envScale;
      float shoulder = smoothstep(0.40, 0.85, t) * (1.0 - rimLine);
      rgb *= 1.0 - specular * shoulder * (1.0 - key) * 0.075;
      float lift = specular * (
        rimLine * (mix(0.14, 0.10, dm) + mix(0.86, 0.90, dm) * directional) * lineAmp +
        caustic * (0.08 + 0.92 * directional) * causticAmp +
        fresnel
      ) * baseSample.a;
      rgb = clamp(rgb + specTint * lift * (1.0 - rgb * mix(0.35, 0.24, dm)), 0.0, 1.0);
    }
  }

  fragColor = vec4(rgb, baseSample.a);
}
