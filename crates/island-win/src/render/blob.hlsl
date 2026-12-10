cbuffer Scene : register(b0) {
    float2 center;
    float2 half_size;
    float radius;
    float exponent;
    float hover;
    float morph;
    float dpi_scale;
    uint has_content;
    float2 padding;
};

Texture2D<float4> content : register(t0);

float4 vertex(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}

float distance_px(float2 p) {
    float2 q = abs(p) - (half_size - radius);
    float2 corner = max(q, 0);
    float arc = exponent == 2.0 ? length(corner)
        : pow(dot(pow(corner, exponent), float2(1, 1)), 1.0 / exponent);
    float raw = arc + min(max(q.x, q.y), 0.0) - radius;
    return raw / max(length(float2(ddx(raw), ddy(raw))), 1e-4);
}

float coverage(float d) {
    return 1.0 - smoothstep(-0.5, 0.5, d);
}

// Tanh approximation to the normal survival function, 0.5 * erfc(x / sqrt(2)).
float gaussian_tail(float x) {
    return rcp(1.0 + exp(1.59576912 * x * (1.0 + 0.044715 * x * x)));
}

float shadow(float2 p, float offset, float sigma) {
    float d = distance_px(p - float2(0, offset * dpi_scale));
    float x = clamp(d / (sigma * dpi_scale), -2.0, 2.0);
    // Integral of the Gaussian truncated at the specified blur radius (2σ).
    float tail = gaussian_tail(2.0);
    return saturate((gaussian_tail(x) - tail) / (1.0 - 2.0 * tail));
}

float4 pixel(float4 position : SV_Position) : SV_Target {
    float2 p = position.xy - center;
    float d = distance_px(p);
    float fill = coverage(d);
    float rim = fill - coverage(d + 1.0);
    float y = saturate(0.5 + p.y / (2.0 * half_size.y));
    float stroke = lerp(lerp(46, 20, y), lerp(61, 31, y), hover) / 255.0;

    float key = shadow(p, lerp(4, 12, morph), lerp(7, 16, morph)) * lerp(71, 102, morph) / 255.0;
    float contact = shadow(p, lerp(1, 2, morph), lerp(1.5, 3, morph)) * lerp(51, 64, morph) / 255.0;
    float shadow_alpha = key + contact * (1.0 - key);

    float4 ink = has_content ? content.Load(int3(position.xy, 0)) : float4(0, 0, 0, 0);
    float3 rgb = ink.rgb * fill + (1.0 - ink.a) * rim * stroke;
    return float4(rgb, fill + (1.0 - fill) * shadow_alpha);
}
