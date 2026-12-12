struct Blob {
    float2 center, half_size;
    float radius, exponent, opacity;
    uint layer;
    float4 stroke;               // RGB and top alpha
    float bottom, key_y, key_sigma, key_alpha;
    float contact_y, contact_sigma, contact_alpha, pad;
};
struct Coupling { uint a, b; float k; uint layer; };
cbuffer Scene : register(b0) {
    uint count, groups, links, raster_pass;
    float3 window_rgb;
    float stroke_width;
    uint stack_slot, stack_depth;
    float2 stack_step;
    Blob blobs[8];
    Coupling edges[7];
};
Texture2DArray<float4> content : register(t0);
static const uint HIGH_CONTRAST_CLUSTER = 1, FOCUS_RING = 2, MENU = 3;

float4 vertex(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
// (implicit distance, analytic gradient in physical pixel coordinates).
float3 contour(float2 p, Blob b) {
    float2 q = abs(p) - (b.half_size - b.radius);
    float2 c = max(q, 0);
    float2 direction = sign(p);
    if (max(c.x,c.y) == 0) {
        return q.x > q.y ? float3(q.x - b.radius, direction.x, 0)
                         : float3(q.y - b.radius, 0, direction.y);
    }
    float n=b.exponent;
    float arc = n==2 ? length(c) : pow(dot(pow(c,n),float2(1,1)),1/n);
    float2 normal = n==2 ? c/arc : pow(abs(c/arc),n-1);
    return float3(arc-b.radius, normal*direction);
}
float distance_px(float3 field) { return field.x / max(length(field.yz),1e-4); }
float coverage(float d) { return 1.0 - smoothstep(-0.5, 0.5, d); }
float gaussian_tail(float x) { return rcp(1.0 + exp(1.59576912 * x * (1.0 + 0.044715 * x * x))); }
float shadow(float3 d, float sigma) {
    float tail = gaussian_tail(2.0);
    return saturate((gaussian_tail(clamp(distance_px(d)/sigma,-2,2))-tail)/(1.0-2.0*tail));
}
float3 bridge(float3 a, float3 b, float k, float h) {
    float3 field = lerp(b,a,h);
    field.x -= k*h*(1-h);
    return field;
}

// 背弧只在前景下沿露出；沿用同一物理像素描边和高对比度配色，不扩展内容遮罩。
float4 stack_arcs(float2 p, Blob b, bool high_contrast) {
    float4 arcs = 0;
    [loop] for (uint i=0; i<stack_depth; ++i) {
        b.half_size.x -= stack_step.x;
        if (b.half_size.x <= 0) break;
        b.radius = min(b.radius, b.half_size.x);
        p.y -= stack_step.y;
        float d = distance_px(contour(p,b));
        float fill = coverage(d);
        float rim = fill - coverage(d + (high_contrast ? stroke_width : 1));
        float3 color = window_rgb*(fill-rim) + b.stroke.rgb*b.bottom*rim;
        arcs += float4(color,fill)*(1-arcs.a);
    }
    return arcs*b.opacity;
}

float4 pixel(float4 position : SV_Position) : SV_Target {
    // These top-level visuals are outside the cluster silhouette mask.
    if (raster_pass == FOCUS_RING) {
        Blob ring = blobs[0];
        float d = distance_px(contour(position.xy - ring.center, ring));
        float alpha = coverage(abs(d) - stroke_width * 0.5) * ring.opacity * ring.stroke.a;
        return float4(ring.stroke.rgb, 1) * alpha;
    }
    if (raster_pass == MENU) {
        // Composite the menu (including its text) at group opacity.
        return content.Load(int4(position.xy, 0, 0)) * blobs[0].opacity;
    }
    bool high_contrast = raster_pass == HIGH_CONTRAST_CLUSTER;
    float3 distances[8], strokes[8];
    float opacities[8];
    float4 result = 0;
    [loop] for (uint group=0; group<groups; ++group) {
        float nearest=1e20, opacity=0, base=0, shade=0;
        float3 stroke=0, field=0;
        [loop] for (uint i=0; i<count; ++i) {
            Blob b = blobs[i];
            if (b.layer != group) continue;
            float2 p = position.xy - b.center;
            float3 d = contour(p,b);
            distances[i] = d;
            float individual = coverage(distance_px(d))*b.opacity;
            base = individual + base*(1-individual);
            if (!high_contrast) {
                float key = shadow(contour(p-float2(0,b.key_y),b),b.key_sigma)*b.key_alpha;
                float contact = shadow(contour(p-float2(0,b.contact_y),b),b.contact_sigma)*b.contact_alpha;
                float s = (key + (1-key)*contact)*b.opacity;
                shade = s + shade*(1-s);
            }
            float t = saturate(0.5 + p.y / max(2*b.half_size.y,1e-4));
            strokes[i] = high_contrast ? b.stroke.rgb
                                       : b.stroke.rgb * lerp(b.stroke.a,b.bottom,t) * b.opacity;
            opacities[i] = b.opacity;
            if (d.x <= nearest) {
                nearest = d.x;
                field = d;
                stroke = strokes[i];
                opacity = b.opacity;
            }
        }
        [loop] for (uint j=0; j<links; ++j) {
            Coupling e = edges[j];
            if (e.layer == group) {
                float3 a=distances[e.a], b=distances[e.b];
                float h = e.k <= 1e-4 ? step(a.x,b.x) : saturate(0.5+0.5*(b.x-a.x)/e.k);
                field = bridge(a,b,e.k,h);
                stroke = lerp(strokes[e.b],strokes[e.a],h);
                opacity = lerp(opacities[e.b],opacities[e.a],h);
                strokes[e.b]=stroke;
                opacities[e.b]=opacity;
                distances[e.b] = field;
            }
        }
        float d = distance_px(field);
        float cover = coverage(d);
        float fill = max(base,cover*opacity);
        float4 ink = content.Load(int4(position.xy,group,0));
        float4 layer;
        if (high_contrast) {
            // The rim takes its opacity from the whole connected silhouette.
            float inner = coverage(d + stroke_width);
            float4 body = ink + float4(window_rgb,1)*fill*(1-ink.a);
            layer = body*inner + float4(stroke,1)*fill*(1-inner);
        } else {
            float rim = cover-coverage(d+1);
            // Content carries its own animated opacity (including anchor absorption).
            float ink_a = ink.a*cover;
            layer = float4(ink.rgb*cover + stroke*rim*(1-ink_a), ink_a + fill*(1-ink_a));
        }
        [branch] if (stack_depth > 0 && blobs[stack_slot].layer == group && cover < 1) {
            Blob front = blobs[stack_slot];
            float2 p = position.xy - front.center;
            // 收起时前景会淡出，仍按完整轮廓遮掉后层，避免透出内部接缝。
            if (p.y > 0) layer += stack_arcs(p, front, high_contrast)*(1-max(cover,layer.a));
        }
        layer.a += shade*(1-layer.a);
        result = layer + result*(1-layer.a);
    }
    return result;
}
