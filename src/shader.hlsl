cbuffer Params : register(b0) {
    uint2  CELL;
    uint2  TCELL;
    float2 GLYPH;
    float2 SLOT;
    float  LOD;
    float  TLOD;
    float2 _pad;
};

Texture2D<float4> fgtex : register(t0);
Texture2D<float>  atlas : register(t1);
Texture2D<float4> bgtex : register(t2);
Texture2D<float4> tfg   : register(t3);
SamplerState      lin   : register(s0);

// Coverage of glyph `g` at pixel `p` in a grid of `cell`-sized cells: the position inside the
// cell (0..1) maps onto the glyph's full-size area in its atlas slot, read at mip level `lod`.
float glyph(uint g, uint2 p, uint2 cell, float lod) {
    float2 f = (float2(p % cell) + 0.5) / float2(cell);
    float2 uv = (float2(g % 16, g / 16) * SLOT + f * GLYPH) / (SLOT * float2(16, 8));
    return atlas.SampleLevel(lin, uv, lod);
}

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 t = float2((id << 1) & 2, id & 2);
    return float4(t * float2(2, -2) + float2(-1, 1), 0, 1);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    uint2 p = uint2(pos.xy);
    uint2 c = p / CELL;
    uint w, h;
    fgtex.GetDimensions(w, h);
    float3 col = bgtex.SampleLevel(lin, pos.xy / float2(uint2(w, h) * CELL), 0).rgb;
    float4 cell = fgtex.Load(int3(c, 0));
    uint g = uint(cell.a * 255.0 + 0.5);
    if (g > 32) {
        col = lerp(col, cell.rgb, glyph(g, p, CELL, LOD));
    }

    // Text layer on top, in its own cell size; blank cells leave the scene untouched.
    uint2 tc = p / TCELL;
    float4 tcell = tfg.Load(int3(tc, 0));
    uint tg = uint(tcell.a * 255.0 + 0.5);
    if (tg > 32) {
        col = lerp(col, tcell.rgb, glyph(tg, p, TCELL, TLOD));
    }
    return float4(col, 1);
}
