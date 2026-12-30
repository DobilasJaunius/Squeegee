// The same glass as glass::pill, on the graphics card. Constants in capitals are filled in from glass.rs.
cbuffer C : register(b0) {
    float4 rect;                                   // the pill inside its canvas
    float2 size; float scale; float sigma;         // canvas size, screen scale, blur strength
    float bend; float tint; float2 origin;         // where a captured window sits on the canvas
    float2 content; float2 dir;                    // captured size, blur direction
    float4 tone; float radius; float count; float cap; float shrink; // colour mixed in against the text, corner radius, pieces
    float4 hue;                                    // coloured light in the glass, and how much
    float4 piece[2 * PIECES];                      // smaller glass on top: rect, then radius, first and last visible row, strength
};
Texture2D tex : register(t0);
SamplerState smp : register(s0);

float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

float4 copy(float4 p : SV_Position) : SV_Target {
    float2 at = p.xy * shrink - origin;            // falls between pixels when it shrinks, and takes their average
    if (any(at < 0) || any(at >= content)) discard;
    return tex.SampleLevel(smp, at / content, 0);
}

float4 blur(float4 p : SV_Position) : SV_Target {
    if (sigma < 0.3) return tex.Load(int3(p.xy, 0));
    float4 sum = 0; float total = 0;
    int n = min((int)ceil(sigma * 2.5), 40);
    for (int i = -n; i <= n; i++) {
        float k = exp(-0.5 * i * i / (sigma * sigma));
        sum += tex.SampleLevel(smp, (p.xy + dir * i) / size, 0) * k;
        total += k;
    }
    return sum / total;
}

float3 sdf(float2 p, float4 box, float r) { // distance, outward normal
    p -= box.xy + box.zw / 2;
    float2 q = abs(p) - box.zw / 2 + r, s = p < 0 ? -1 : 1;
    if (q.x > 0 && q.y > 0) { float l = max(length(q), 1e-4); return float3(l - r, s * q / l); }
    return q.x > q.y ? float3(q.x - r, s.x, 0) : float3(q.y - r, 0, s.y);
}

float curve(float d, float bezel) { // slope of a rounded glass edge: steep at the rim, flat inside
    float t = saturate(-d / bezel);
    return 1 - sqrt(max(1 - (1 - t) * (1 - t), 0));
}

float4 glass(float4 pos : SV_Position) : SV_Target {
    float2 p = pos.xy;
    float3 f = sdf(p, rect, radius);
    float d = f.x; float2 n = f.yz;
    float bezel = min(BEZEL * scale, radius);
    float drop = max(sdf(p - float2(0, 3 * scale), rect, radius).x, 0) / (7 * scale);
    float shade = SHADOW * exp(-drop * drop);
    if (shade < 0.004) shade = 0;
    float cover = saturate(0.5 - d);
    float t = saturate(-d / bezel);
    float2 s = n * bend * scale * bezel / (BEZEL * scale) * curve(d, bezel);
    [loop] for (int i = 0; i < (int)count; i++) {
        float4 box = piece[2 * i], more = piece[2 * i + 1];
        if (any(p < box.xy) || any(p > box.xy + box.zw) || p.y < more.y || p.y > more.z) continue;
        float3 e = sdf(p, box, more.x);
        if (e.x > 0) continue;
        // a thicker lens than the panel itself: it also makes what is behind it a little larger
        s += e.yz * bend * scale * 1.1 * more.w * curve(e.x, TILE_BEZEL * scale) + (p - box.xy - box.zw / 2) * 0.06 * more.w;
        break;
    }
    float3 c = float3(tex.SampleLevel(smp, (p - s * (1 - DISPERSION)) / size, 0).r,
                      tex.SampleLevel(smp, (p - s) / size, 0).g,
                      tex.SampleLevel(smp, (p - s * (1 + DISPERSION)) / size, 0).b);
    c = lerp(c, tone.rgb, tone.a);
    if (cap > 0) {                                 // something bright behind it must not swallow white text
        float l = dot(c, float3(0.299, 0.587, 0.114));
        c *= cap * (1 - exp(-l / cap)) / max(l, 0.001);
    } else if (cap < 0) {                          // the same for dark text
        float l = 1 - dot(c, float3(0.299, 0.587, 0.114));
        c = 1 - (1 - c) * -cap * (1 - exp(l / cap)) / max(l, 0.001);
    }
    float grey = dot(c, float3(0.299, 0.587, 0.114));
    float facing = dot(n, float2(-0.45, -0.893));
    float rim = saturate(1 - abs(d + 0.9 * scale) / (0.9 * scale));
    float glint = facing * facing * (facing > 0 ? 1 : 0.55);
    float glow = pow(1 - t, 3) * (0.05 + 0.13 * glint);
    float white = min(tint + glow + rim * (0.16 + 0.62 * glint), 1);
    c = saturate(grey + (c - grey) * SATURATION);
    c = lerp(c, hue.rgb, hue.a * (0.10 + 0.22 * saturate((p.y - rect.y) / rect.w) + 0.50 * (1 - t) * (1 - t)));
    c += (1 - c) * white;
    return float4(c * cover, cover + shade * (1 - cover));
}
