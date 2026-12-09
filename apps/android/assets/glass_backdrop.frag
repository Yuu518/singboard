#include <flutter/runtime_effect.glsl>

uniform vec2 imageSize;
uniform float dark;
uniform sampler2D backdrop;
out vec4 fragColor;

vec2 texcoord(vec2 point, vec2 safeSize) {
  vec2 clamped = clamp(point, vec2(0.5), max(safeSize - vec2(0.5), vec2(0.5)));
  vec2 uv = clamped / safeSize;
#ifdef IMPELLER_TARGET_OPENGLES
  uv.y = 1.0 - uv.y;
#endif
  return uv;
}

vec3 nightToneMap(vec3 c) {
  float l = dot(c, vec3(0.2126, 0.7152, 0.0722));
  float targetL = l * (0.94 / (1.0 + 1.30 * pow(max(l, 0.0001), 1.15)));
  float ratio = targetL / max(l, 0.0001);
  vec3 mapped = vec3(targetL) + (c - vec3(l)) * (ratio * 1.14);
  float cool = smoothstep(0.08, 0.75, l);
  mapped *= mix(vec3(1.0), vec3(0.94, 0.97, 1.06), cool);
  return clamp(mapped, 0.0, 1.0);
}

void main() {
  vec2 pos = FlutterFragCoord().xy;
  vec2 safeSize = max(imageSize, vec2(1.0));
  vec4 s = texture(backdrop, texcoord(pos, safeSize));
  float a = s.a;
  vec3 rgb = a > 0.001 ? clamp(s.rgb / a, 0.0, 1.0) : vec3(0.0);
  float dm = clamp(dark, 0.0, 1.0);
  vec3 lightRgb = mix(rgb, vec3(1.0), 0.09);
  vec3 darkRgb = nightToneMap(rgb);
  rgb = mix(lightRgb, darkRgb, dm);
  fragColor = vec4(rgb * a, a);
}
