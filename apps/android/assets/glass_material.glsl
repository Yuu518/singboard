float squircleSdf(vec2 local, vec2 halfSize, float radiusVal, float n, out vec2 grad) {
  const float panelDiagonalScale = 1.1676;
  float opticalRadius = n > 2.01 ? radiusVal * panelDiagonalScale : radiusVal;
  float r = min(opticalRadius, min(halfSize.x, halfSize.y));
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

vec2 glassRimNormal(vec2 local, vec2 halfSize, float r, float rim, float n, float t, vec2 sdfNormal) {
  if (rim <= r) return sdfNormal;
  vec2 bevelNormal;
  squircleSdf(local, halfSize, rim, min(n, 3.2), bevelNormal);
  return normalize(mix(bevelNormal, sdfNormal, t * t));
}

const vec3 glassLuma = vec3(0.2126, 0.7152, 0.0722);

float glassBend(float t, vec2 normal, float clarity) {
  float curvature = abs(normal.x * normal.y) * 2.0;
  float bend = t * t * (2.0 - t) * (0.82 + 0.18 * curvature);
  return bend * (1.0 + clarity * (0.72 * t - 0.24));
}

vec3 glassSurface(vec3 rgb, vec3 ambient, vec4 wash, float contrast, float dm, float control, float clarity) {
  float level = dot(rgb, glassLuma);
  float guard = smoothstep(0.0, 0.05, wash.a) * smoothstep(0.0, 0.025, abs(contrast));
  float scatter = mix(0.14, 0.07, dm) * (1.0 - smoothstep(0.82, 0.88, wash.a));
  vec3 chroma = ambient - dot(ambient, glassLuma);
  vec3 diffuse = clamp(mix(wash.rgb, ambient + chroma, scatter), 0.0, 1.0);
  vec3 transmitted = rgb * (1.0 - dm * guard * 0.16 * (level + wash.a));
  rgb = mix(transmitted, diffuse, wash.a);
  float energy = sqrt(max(dot(rgb * rgb, glassLuma), 0.0));
  float y = mix(dot(rgb, glassLuma), energy, 0.70);
  if (control < 0.5 && dm < 1.0 && y < 0.56 && guard > 0.0) {
    float horizontal = min(dot(glassReflection(vec2(18.0, 0.0)), glassLuma),
        dot(glassReflection(vec2(-18.0, 0.0)), glassLuma));
    float vertical = min(dot(glassReflection(vec2(0.0, 18.0)), glassLuma),
        dot(glassReflection(vec2(0.0, -18.0)), glassLuma));
    float source = dot(glassReflection(vec2(0.0)), glassLuma);
    float local = smoothstep(0.42, 0.88, max(horizontal, vertical)) * (1.0 - smoothstep(0.35, 0.75, source));
    rgb += guard * (1.0 - dm) * local * (0.56 - y) / (1.0 - y) * (1.0 - rgb);
  }
  float ceiling = control < 0.5 ? 0.42 + 0.05 * clarity - 0.20 * wash.a + 0.036 * energy : 0.207 + 0.24 * energy;
  float shade = max(energy - ceiling, 0.0) / max(energy, 0.001);
  rgb -= guard * dm * shade * rgb;
  rgb += guard * dm * control * (1.0 - wash.a) * max(0.125 + 0.40 * level - y, 0.0);
  return rgb;
}

vec3 glassHighlights(vec3 rgb, vec3 envRgb, vec2 normal, float safeRim, float edgeDist,
    float t, vec2 halfSize, float radius, vec2 lightDir, float loupe, float specular, float themeDark) {
  if (specular <= 0.001 || t <= 0.0) return rgb;
  float minHalf = min(halfSize.x, halfSize.y);
  float curvature = smoothstep(0.4, 1.0, radius / minHalf);
  float roundness = curvature * smoothstep(0.0, 1.0, minHalf / max(halfSize.x, halfSize.y));
  float vertical = normal.y * normal.y;
  float face = mix(vertical * (0.8 + 0.2 * vertical), 0.56, roundness);
  float incidence = dot(normal, normalize(lightDir));
  float key = incidence * incidence * (0.75 + 0.25 * incidence);
  float width = max(0.90, safeRim * 0.048) + 0.44 * face;
  float line = 1.0 - smoothstep(0.0, width, edgeDist);
  float roll = smoothstep(0.0, 0.16, 1.0 - t) * t * t * t;
  float level = dot(envRgb, glassLuma);
  float bright = smoothstep(0.48, 0.95, level);
  float side = (1.0 - face) * (1.0 - roundness) * 0.030 * (1.0 - smoothstep(0.0, 0.20, 1.0 - t));
  float shade = roll * (0.035 + 0.11 * bright) * (1.0 - 0.30 * key);
  float energy = 0.60 + 0.40 * smoothstep(0.18, 0.60, level);
  float light = line * face * (0.63 + 0.22 * key) * energy + roll * face * 0.045 * (1.0 - bright);
  float strength = specular * (1.0 + 0.15 * loupe);
  float reflection = strength * mix(1.0, 0.36 + 0.12 * roundness, themeDark);
  vec3 tint = vec3(1.0);
  if (line * face > 0.0) {
    float reach = min(safeRim * 1.30, minHalf * 0.90);
    vec3 reflected = glassReflection(-normal * reach);
    float peak = max(max(reflected.r, reflected.g), reflected.b);
    float chroma = peak - min(min(reflected.r, reflected.g), reflected.b);
    tint = clamp(1.0 - (peak - reflected) * 1.18, 0.0, 1.0);
    rgb = mix(rgb, reflected, reflection * line * face * chroma * 0.78);
  }
  rgb *= 1.0 - strength * (side + shade);
  return clamp(rgb + reflection * light * tint * (1.0 - rgb * 0.45), 0.0, 1.0);
}
