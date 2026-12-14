// The luma of an HDR picture, at the size the flow is found at and six halvings of it: what LSFG's own first pass
// makes of an SDR picture, for pictures whose values that pass does not expect (crate::lsfg). larp's own.
//
// The model was made for the gamma-encoded values of SDR pictures, where 1 is white. So the luma is taken in light,
// white is put at 1 as there, the encoding of SDR applied, and what is brighter than white pressed into the last
// quarter, so that highlights keep edges to follow.
//
// Written for both compilers `D3DCompile` may be: Microsoft's, and Wine's, which has no arrays of textures in shader
// model 5.1.

cbuffer Constants : register(b0)
{
    uint2 unused0;
    uint2 unused1;
    uint encoding; // 1 PQ of BT.2020 (HDR10), 2 light of BT.709 with 1 at 80 nits (scRGB)
    uint unused2;
    float unused3;
    float unused4;
};

Texture2D<float4> picture : register(t0);
SamplerState linear_sampler : register(s0);
RWTexture2D<unorm float> level0 : register(u0);
RWTexture2D<unorm float> level1 : register(u1);
RWTexture2D<unorm float> level2 : register(u2);
RWTexture2D<unorm float> level3 : register(u3);
RWTexture2D<unorm float> level4 : register(u4);
RWTexture2D<unorm float> level5 : register(u5);
RWTexture2D<unorm float> level6 : register(u6);

// The white of SDR pictures, in nits (ITU-R BT.2408).
static const float WHITE = 203.0;

float light(float3 c)
{
    if (encoding == 1u)
    {
        float3 p = pow(saturate(c), 1.0 / 78.84375);
        float3 nits = 10000.0 * pow(max(p - 0.8359375, 0.0) / (18.8515625 - 18.6875 * p), 1.0 / 0.1593017578125);
        return dot(nits, float3(0.2627, 0.6780, 0.0593));
    }
    return max(dot(c, float3(0.2126, 0.7152, 0.0722)), 0.0) * 80.0;
}

float luma(uint2 at, float2 size)
{
    float v = pow(light(picture.SampleLevel(linear_sampler, (float2(at) + 0.5) / size, 0).rgb) / WHITE, 1.0 / 2.2);
    return v <= 0.75 ? v : 1.0 - 0.25 * exp((0.75 - v) * 4.0);
}

groupshared float shared_luma[256];

// A group makes 64x64 of the finest level, a thread 4x4 of them, 2x2 of the next and one of the third; the group
// makes the rest from the third.
[numthreads(16, 16, 1)]
void main(uint3 thread : SV_DispatchThreadID, uint3 group : SV_GroupID, uint3 local : SV_GroupThreadID)
{
    uint width, height;
    level0.GetDimensions(width, height);
    float2 size = float2(width, height);
    float third = 0.0;
    [unroll] for (uint y = 0; y < 2; y++)
    {
        [unroll] for (uint x = 0; x < 2; x++)
        {
            float second = 0.0;
            [unroll] for (uint i = 0; i < 4; i++)
            {
                uint2 at = thread.xy * 4 + uint2(x, y) * 2 + uint2(i & 1, i >> 1);
                float v = luma(at, size);
                level0[at] = v;
                second += v * 0.25;
            }
            level1[thread.xy * 2 + uint2(x, y)] = second;
            third += second * 0.25;
        }
    }
    level2[thread.xy] = third;
    uint here = local.y * 16 + local.x;
    shared_luma[here] = third;
    [unroll] for (uint level = 3; level < 7; level++)
    {
        GroupMemoryBarrierWithGroupSync();
        uint step = 1u << (level - 2);
        uint half_step = step >> 1;
        if ((local.x & (step - 1)) == 0 && (local.y & (step - 1)) == 0)
        {
            float v = 0.25 * (shared_luma[here] + shared_luma[here + half_step] + shared_luma[here + half_step * 16]
                + shared_luma[here + half_step * 17]);
            shared_luma[here] = v;
            uint2 at = group.xy * (16 >> (level - 2)) + local.xy / step;
            if (level == 3) level3[at] = v;
            else if (level == 4) level4[at] = v;
            else if (level == 5) level5[at] = v;
            else level6[at] = v;
        }
    }
}
