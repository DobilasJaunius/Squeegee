// An app icon inside a drop of glass, and the waves it makes when it lands. Lies over the whole screen.
cbuffer C : register(b0) {
    float2 middle; float2 drop;   // where it lands, where it is now
    float2 flight; float bead; float icon; // direction it moves, half sizes of the drop and the icon in it
    float2 size; float stretch; float scale;
    float front; float power; float seen; float fade; // how far the first wave got, its strength, 1 = `under` is there, drop opacity
    float4 zone; float shown; float3 unused; // the part of the screen a window would fill, and how visible that is
};
Texture2D under : register(t0); // what is on the screen
Texture2D art : register(t1);
SamplerState smp : register(s0);
static const float2 LIGHT = float2(-0.45, -0.893);

float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1);
}

float around(float x) { return x > 0 ? exp(-5 * x * x) : exp(0.95 * x); } // sharp in front, a few rings behind
float height(float x) { return cos(6.2832 * x) * around(x); }

float3 bent(float2 p, float2 by) { // each colour bends a little differently, like in the panels
    return float3(under.SampleLevel(smp, (p - by * 0.9) / size, 0).r, under.SampleLevel(smp, (p - by) / size, 0).g,
                  under.SampleLevel(smp, (p - by * 1.1) / size, 0).b);
}

float3 sdf(float2 p, float4 box, float r) { // distance, outward normal
    p -= box.xy + box.zw / 2;
    float2 q = abs(p) - box.zw / 2 + r, s = p < 0 ? -1 : 1;
    if (q.x > 0 && q.y > 0) { float l = max(length(q), 1e-4); return float3(l - r, s * q / l); }
    return q.x > q.y ? float3(q.x - r, s.x, 0) : float3(q.y - r, 0, s.y);
}

float4 main(float4 pos : SV_Position) : SV_Target {
    float2 p = pos.xy, by = 0;
    float shine = 0, cover = 0;
    if (power > 0) {
        float2 d = p - middle;
        float r = max(length(d), 0.001), x = (r - front) / (104 * scale);
        float slope = (height(x + 0.02) - height(x - 0.02)) / 0.25; // about -1 to 1
        float much = power * smoothstep(0, 30 * scale, r);
        by = d / r * slope * much * 18 * scale;
        shine = slope * dot(d / r, LIGHT) * much;
        cover = saturate(around(x) * much * 14 - 0.1) * seen;
    }
    float milk = 0;
    if (shown > 0.004) {
        float4 box = float4(zone.xy + 8 * scale, max(zone.zw - 16 * scale, 1));
        float3 f = sdf(p, box, min(14 * scale, min(box.z, box.w) / 2));
        float inside = saturate(0.5 - f.x) * shown * seen, t = saturate(-f.x / (16 * scale));
        float facing = dot(f.yz, LIGHT);
        by += f.yz * 24 * scale * (1 - sqrt(max(1 - (1 - t) * (1 - t), 0))) * inside;
        float rim = saturate(1 - abs(f.x + scale) / scale);
        milk = inside * (0.17 + 0.10 * pow(1 - t, 3) + rim * (0.22 + 0.4 * facing * facing));
        cover = max(cover, inside);
    }
    float3 c = 0;
    float2 q = p - drop, side = float2(-flight.y, flight.x);
    q = flight * dot(q, flight) / stretch + side * dot(q, side) * sqrt(stretch); // longer where it is going, and thinner
    float far = length(q), edge = saturate((bead - far) / 1.5 + 0.5) * fade;
    if (edge > 0) {
        float t = saturate(far / bead);
        float2 n = q / max(far, 0.001);
        by += n * bead * 0.75 * (1 - sqrt(max(1 - t * t * t, 0))); // a small ball of glass
        float facing = dot(n, LIGHT);
        float rim = pow(t, 7) * (0.12 + 0.6 * facing * facing * (facing > 0 ? 1 : 0.5));
        c = seen > 0 ? bent(p, by) : 0.5;
        c += (1 - c) * saturate(0.1 + rim);
        float a = edge * (seen > 0 ? 1 : 0.35 + rim * 0.5);
        c = lerp(bent(p, by), c, a >= cover ? 1 : a);
        cover = max(cover, a);
    } else if (cover > 0) {
        c = bent(p, by);
    }
    c += (1 - c) * milk * (1 - edge);
    c += (1 - c) * max(shine, 0) * 0.42;
    c *= 1 - max(-shine, 0) * 0.16; // no hard shadows
    float4 o = float4(saturate(c) * cover, cover);
    float2 uv = q / (2 * max(icon, 0.5)) + 0.5;
    if (all(uv > 0) && all(uv < 1)) {
        float4 i = art.SampleLevel(smp, uv, 0) * fade;
        o = i + o * (1 - i.a);
    }
    return o;
}
