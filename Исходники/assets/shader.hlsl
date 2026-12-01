// Rimora: окно-рамка, мыльный пузырь и пузыри внутри него. Один проход, без текстур.
// Сборка: build.ps1 компилирует этот файл в vs.cso и ps.cso.
cbuffer C : register(b0)
{
    float2 win;  float scale; float time;     // размер окна (dip), px/dip, секунды
    float2 bc;   float br;    float wob;      // центр и радиус пузыря, сила колебаний
    float2 mouse; float bulge; float ripple;  // направление курсора, его сила, возраст волны
    float used;  float cached; float thr; float load;
    float spin;  float busy;  float flash; float count;
    float4 ext;                               // x: видны ли внутренние пузыри
    float4 item[40];                          // x, y, r, непрозрачность
    float4 icol[40];                          // rgb, выделение
};

float4 vs(uint id : SV_VertexID) : SV_Position
{
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? -3.0 : 1.0, 0, 1);
}

static const float PI = 3.14159265;

float sdRR(float2 p, float2 h, float r)
{
    float2 q = abs(p) - h + r;
    return min(max(q.x, q.y), 0) + length(max(q, 0)) - r;
}

// Доля периметра от середины низа (0) до середины верха (1), симметрично по бокам.
float arc(float2 p, float2 h, float r)
{
    float x = abs(p.x), y = p.y, a = h.x - r, b = h.y - r, c = PI * 0.5 * r;
    float total = 2 * a + 2 * b + 2 * c, s;
    if (x > a && y > b)       s = a + r * atan2(x - a, y - b);
    else if (x > a && y < -b) s = a + c + 2 * b + r * atan2(-b - y, x - a);
    else if (h.x - x < h.y - abs(y)) s = a + c + (b - y);
    else                      s = y > 0 ? x : total - x;
    return saturate(s / total);
}

float3 rotY(float3 v, float a) { float s, c; sincos(a, s, c); return float3(c * v.x + s * v.z, v.y, c * v.z - s * v.x); }
float3 rotX(float3 v, float a) { float s, c; sincos(a, s, c); return float3(v.x, c * v.y - s * v.z, s * v.y + c * v.z); }
float3 spun(float3 n) { return rotX(rotY(n, spin), spin * 0.37 + 0.4); }

float disp(float3 n)
{
    float3 q = spun(n);
    float t = time;
    float w = sin(q.x * 2.1 + t * 0.9) * sin(q.y * 2.4 - t * 0.7)
            + 0.60 * sin(q.z * 3.3 + t * 1.2) * sin(q.x * 2.2 - t * 0.5)
            + 0.30 * sin(q.y * 4.7 + t * 1.5 + q.z * 2.0);
    float d = w * wob;
    float3 m = normalize(float3(mouse, -0.75));
    float k = saturate(dot(n, m));
    d += bulge * 0.075 * k * k * k;
    float g = acos(clamp(dot(n, m), -0.999, 0.999));
    d += 0.06 * exp(-ripple * 2.6) * sin(g * 8.0 - ripple * 13.0) * exp(-g * 0.7);
    return d;
}

float map(float3 p)
{
    float l = length(p);
    return l - 1.0 - disp(p / max(l, 1e-4));
}

float3 film(float3 n, float ndv)
{
    float3 w = spun(n) * 1.5;
    float tt = time * 0.22;
    [unroll] for (int i = 0; i < 4; i++)
        w += 0.6 * sin(w.yzx * 1.6 + tt + i * 1.7);
    float f = 0.5 + 0.5 * sin(w.x + w.y * 1.2 - w.z * 0.6);
    float thick = 250.0 + 330.0 * f + 110.0 * n.y;   // нм: внизу плёнка толще
    float ct = sqrt(1.0 - (1.0 - ndv * ndv) / 1.77);
    float3 ph = 4.0 * PI * 1.33 * thick * ct / float3(650, 540, 450);
    return 0.5 - 0.5 * cos(ph);
}

float softbox(float3 r, float3 k, float2 size)
{
    float3 u = normalize(cross(float3(0, 1, 0), k)), v = cross(k, u);
    float a = dot(r, k);
    float2 uv = float2(dot(r, u), dot(r, v)) / max(a, 0.02);
    float d = sdRR(uv, size, 0.12);
    float bar = smoothstep(0.015, 0.035, abs(uv.x));  // переплёт окна
    return a > 0 ? smoothstep(0.06, -0.05, d) * bar : 0;
}

float4 ps(float4 pos : SV_Position) : SV_Target
{
    float2 p = pos.xy / scale;
    float2 h = win * 0.5, q = p - h;

    // Форма окна едва заметно дышит, как на эскизе.
    float2 hh = h - 8.0;
    float s = arc(q, hh, 40.0);
    float wave = sin(q.x * 0.013 + time * 0.55) * cos(q.y * 0.011 - time * 0.4);
    float d = sdRR(q, hh, 40.0) + 1.8 * wave;
    float cover = saturate(0.5 - d * scale);
    if (cover <= 0) return 0;

    float3 tint = lerp(float3(0.10, 0.62, 1.0), float3(1.0, 0.56, 0.12), smoothstep(0.84, 0.92, load));
    tint = lerp(tint, float3(1.0, 0.22, 0.18), smoothstep(0.92, 0.98, load));

    float3 col = float3(0.0275, 0.0314, 0.055);

    // Рамка-шкала: занято, кэш, свободно.
    float fill = 1.0 - smoothstep(used - 0.002, used + 0.002, s);
    float fc = 1.0 - smoothstep(used + cached - 0.002, used + cached + 0.002, s);
    float width = 10.0 + (0.9 + busy) * sin(s * 42.0 - time * 2.0) * fill;
    float band = saturate((d + width) * scale + 0.5);
    float3 fu = lerp(float3(0.290, 0.329, 0.902), tint, smoothstep(0.84, 0.94, load) * 0.85);
    fu *= 0.90 + 0.22 * sin(s * 11.0 - time * 1.3) + 0.5 * busy * pow(0.5 + 0.5 * sin(s * 18.0 + time * 9.0), 6.0);
    float3 fr = lerp(float3(0.082, 0.094, 0.169), float3(0.169, 0.200, 0.565), fc);
    fr = lerp(fr, fu, fill);
    float tick = thr > 0 ? smoothstep(0.0034, 0.0020, abs(s - thr)) : 0;
    fr = lerp(fr, float3(0.95, 0.96, 1.0), tick);
    fr += flash * float3(0.10, 0.45, 0.65) * (1 - fill);
    col = lerp(col, fr, band);

    // Мелкие пузыри: программы, части памяти и капли при очистке.
    [loop] for (int i = 0; i < (int)count; i++)
    {
        float4 it = item[i];
        float2 o = (p - it.xy) / max(it.z, 0.01);
        float l = length(o);
        if (l < 1.06)
        {
            float cv = saturate(0.5 - (l - 1.0) * it.z * scale);
            float nz = sqrt(saturate(1.0 - l * l));
            float rim = pow(1.0 - nz, 2.2);
            float3 c = icol[i].rgb;
            float sw = 0.5 + 0.5 * sin(o.x * 2.5 + o.y * 3.5 + time * 0.8 + i * 2.1);
            float3 c2 = lerp(c, c.gbr, 0.45 * sw * rim);
            float3 body = c * (0.13 + 0.12 * icol[i].w) + c2 * rim * (0.95 + 0.5 * icol[i].w);
            float2 hp = o - float2(-0.42, -0.52);
            hp = float2(hp.x * 0.8 + hp.y * 0.6, hp.y * 0.8 - hp.x * 0.6);
            body += 0.55 * smoothstep(1.0, 0.0, length(hp / float2(0.10, 0.22)));
            body += 0.16 * smoothstep(1.0, 0.2, length((o - float2(0.45, 0.60)) / float2(0.20, 0.10)));
            col = lerp(col, body, cv * it.w * 0.92);
        }
    }

    // Большой пузырь: трассировка деформированной сферы.
    float2 b = (p - bc) / br;
    if (dot(b, b) < 1.75)
    {
        float3 ro = float3(b, -1.4), hit = ro;
        float t = 0, best = 10;
        [loop] for (int k = 0; k < 40; k++)
        {
            float3 pp = ro + float3(0, 0, t);
            float m = map(pp);
            if (m < best) { best = m; hit = pp; }
            if (m < 0.0008 || t > 2.6) break;
            t += m * 0.75;
        }
        float cv = saturate(1.0 - best * br * scale * 0.9);
        if (cv > 0)
        {
            float2 e = float2(0.004, 0);
            float3 n = normalize(float3(
                map(hit + e.xyy) - map(hit - e.xyy),
                map(hit + e.yxy) - map(hit - e.yxy),
                map(hit + e.yyx) - map(hit - e.yyx)));
            float ndv = saturate(-n.z);
            float rim = pow(1.0 - ndv, 2.0);
            float edge = pow(1.0 - ndv, 7.0);
            float3 fl = film(n, ndv);
            float lum = dot(fl, float3(0.3, 0.5, 0.2));
            fl = lerp(fl, tint * (0.35 + 1.25 * lum), 0.50 + 0.30 * smoothstep(0.84, 0.95, load));
            float3 back = film(float3(-n.x, -n.y, n.z), ndv);
            back = lerp(back, tint * dot(back, 0.333), 0.5);

            float3 r = reflect(float3(0, 0, 1), n);
            float3 rb = reflect(float3(0, 0, 1), float3(-n.x, -n.y, n.z));
            float3 kd = normalize(float3(-0.72, -0.76, -0.16));
            float shine = 1.0 - 0.80 * ext.x;
            float key = softbox(r, kd, float2(0.21, 0.27)) * shine;
            float side = softbox(r, normalize(float3(0.85, 0.35, -0.10)), float2(0.12, 0.45)) * shine;
            float bk = softbox(rb, kd, float2(0.21, 0.27)) * shine;
            float clearMid = smoothstep(0.10, 0.85, length(b));

            float3 g = fl * rim * (1.15 + 0.5 * busy)
                     + fl * 0.085 * clearMid
                     + back * 0.16 * rim
                     + tint * edge * 0.85
                     + key * lerp(float3(1, 1, 1), fl, 0.45) * 0.60
                     + side * tint * 0.35
                     + bk * lerp(float3(1, 1, 1), back, 0.5) * 0.14;
            g += flash * tint * rim * 0.9;
            g = 1.0 - exp(-g * 1.25);
            col = col * (1.0 - 0.30 * rim * cv) + g * cv;
        }
    }

    // Дизеринг против полос на тёмном фоне.
    float noise = frac(52.9829189 * frac(dot(pos.xy, float2(0.06711056, 0.00583715))));
    col = saturate(col) + (noise - 0.5) / 255.0;
    return float4(saturate(col) * cover, cover);
}
