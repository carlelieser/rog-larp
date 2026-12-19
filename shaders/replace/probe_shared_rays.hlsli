// probe_shared_rays.hlsli: one ray for several of a probe's directions, where a frame traces more probes
// than the title's own budget: shared by the replacements of the two light caches' gather programs,
// Primary_GatherVBuffer_WithFar (3592426e3e9142d8) and IrradianceCache_GatherVBuffer_WithFar
// (b58eb3ca6ee46427), and their forms without the far structure, Primary_GatherVBuffer (aeb93e0888250bd3) and
// IrradianceCache_GatherVBuffer (a74a0746279f960d).
//
// The title's schedulers (321cc098721d9ca3, 29cb081b31c4db70) list the probes to trace in a frame: at most 256
// whose light is old, and with no bound every probe that has none yet (one the camera's movement brought in).
// So a frame in which the list is longer than 256 is one that brings in many probes at once, and all of those
// trace every direction.
//
// The first PROBES_IN_FULL of the list are traced as the console does. A probe after them traces one ray for a
// block of its directions: 2x2 texels of the probe's octahedral map, or 2x1 where the map is 8x8 (64 rays). The
// ray goes through the middle of the block's directions. The rays of a probe are packed into its first groups,
// 32 to a wave; its other groups end at once.
//
// What the passes after this one read is written for every direction, as if each had its own ray: the triangle,
// the place on it and the material bin are the shared ray's, and the counts are added once for each direction.
// The distance is the direction's own. The shade passes (2fe078146e7045ff 0x9c8-0x9e0) put the hit at origin +
// direction * distance with the direction of the texel, so a distance copied from another direction would put
// the point behind the wall or under the ground it lies on, where it is in shadow. It is where the direction
// meets the plane of the triangle hit, whose vertices the layer keeps (README "The hit triangle's positions").
//
// Such a probe is traced again in full when its age brings it into the budget.

#define PROBES_IN_FULL 256u

// The layer's copies of the triangles' positions, and the instance arrays of the top levels at t248 and t249
// (the second only in the programs with the far structure).
RWByteAddressBuffer rt_pool : register(u254, space1);
RWByteAddressBuffer rt_instances0 : register(u248, space1);
RWByteAddressBuffer rt_instances1 : register(u249, space1);

// Whether this lane's ray is shared, and by how many texels each way (1, 1 where it is not).
static bool shared_ray = false;
static uint2 shared_block = uint2(1u, 1u);
static float3 shared_origin;
static float3 shared_direction;
// The last triangle hit: its plane's normal, and how far along the ray the hit is from the probe. A distance
// below 0 is none.
static float3 shared_normal;
static float shared_hit = -1.0f;

// The title's hash of a probe's position and a texel, to the two offsets of the texel's direction in it.
struct ProbeTexels
{
    uint3 cell;    // the hash's word of each axis of the probe's position
    float jitter;  // how much of a texel the direction moves
    uint size;     // the texels of the map's side
    bool by_rows;  // the texel's number is y * size + x, or x * size + y
};
static ProbeTexels shared_texels;

uint probe_hash_word(uint v)
{
    return ((v & 16777215u) * 12616645u) + 1013904223u;
}

uint mul_low24(uint a, uint b)
{
    return (a & 16777215u) * (b & 16777215u);
}

// The direction of a texel of the probe's map: the programs' own computation (3592426e3e9142d8 0x3dc-0x634).
float3 probe_direction(uint2 texel)
{
    uint number = shared_texels.by_rows ? (texel.y * shared_texels.size + texel.x) : (texel.x * shared_texels.size + texel.y);
    uint w = probe_hash_word(number);
    uint3 cell = shared_texels.cell;
    uint a = mul_low24(cell.y, w) + cell.x;
    uint b = mul_low24(a, cell.z) + cell.y;
    uint c = mul_low24(a, b) + cell.z;
    uint d = mul_low24(b, c) + w;
    uint b2 = (b >> 12u) ^ b;
    uint u = mul_low24(b2, (d >> 12u) ^ d) + ((a >> 12u) ^ a);
    uint v = mul_low24(u, (c >> 12u) ^ c) + b2;
    float2 moved = float2(uint2(u, v) & 16777215u) * 5.9604644775390625e-08f - 0.5f;
    float2 p = (float2(texel) + 0.5f + moved * shared_texels.jitter) / float(shared_texels.size) * 2.0f - 1.0f;
    // The equal-area octahedral map.
    float2 q = abs(p);
    float side = 1.0f - q.x - q.y;
    float r = 1.0f - abs(side);
    float turn = (r > 0.0f) ? (((q.y - q.x) / r + 1.0f) * 0.785398185253143310546875f) : 0.0f;
    float s = sqrt(max(2.0f - r * r, 0.0f)) * r;
    float z = abs(1.0f - r * r);
    return float3((p.x < 0.0f) ? -abs(cos(turn)) * s : abs(cos(turn)) * s,
                  (p.y < 0.0f) ? -abs(sin(turn)) * s : abs(sin(turn)) * s,
                  (side < 0.0f) ? -z : z);
}

// The lane's texel where probe `item` of the frame's list shares its rays: the first of its block. `number` is the
// lane's number among the probe's rays (its group times 32, and the lane). False: no ray is left for this lane.
bool share_rays(uint item, uint number, uint size, inout uint2 texel)
{
    if (item < PROBES_IN_FULL || (size & 1u) != 0u)
        return true;
    shared_ray = true;
    shared_block = (size > 8u) ? uint2(2u, 2u) : uint2(2u, 1u);
    uint2 blocks = uint2(size, size) / shared_block;
    if (number >= blocks.x * blocks.y)
        return false;
    texel = uint2(number % blocks.x, number / blocks.x) * shared_block;
    return true;
}

// The shared ray's direction: the middle of those of the block's texels.
void share_direction(uint2 texel, float3 origin)
{
    float3 sum = 0.0f.xxx;
    for (uint k = 0u; k < shared_block.x * shared_block.y; k++)
        sum += probe_direction(texel + uint2(k & 1u, k >> 1u));
    shared_origin = origin;
    shared_direction = normalize(sum);
}

// Keeps the plane of a triangle hit: of geometry `geometry`, triangle `primitive` of the bottom level whose copy is
// at `copy`, `along` from the probe.
void keep_hit_plane(uint copy, uint geometry, uint primitive, float3x4 to_world, float along)
{
    shared_hit = -1.0f;
    if (copy == 4294967295u)
        return;
    uint geometries = rt_pool.Load(copy);
    if (geometry >= geometries)
        return;
    uint2 first = rt_pool.Load2(copy + 4u + 4u * geometry);
    if (primitive >= first.y - first.x)
        return;
    uint at = copy + 4u * (geometries + 2u) + 36u * (first.x + primitive);
    float3 v0 = asfloat(rt_pool.Load3(at));
    float3 e1 = mul((float3x3)to_world, asfloat(rt_pool.Load3(at + 12u)) - v0);
    float3 e2 = mul((float3x3)to_world, asfloat(rt_pool.Load3(at + 24u)) - v0);
    shared_normal = cross(e1, e2);
    shared_hit = along;
}

// After each walk, on its query: a later walk of the same lane is only traced where the earlier ones hit nothing.
#define KEEP_HIT(q, instances)                                                                                  \
    if (shared_ray && q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)                                              \
    {                                                                                                             \
        keep_hit_plane(instances.Load(4u * q.CommittedInstanceIndex()), q.CommittedGeometryIndex(),               \
                       q.CommittedPrimitiveIndex(), q.CommittedObjectToWorld3x4(),                                \
                       dot(q.WorldRayOrigin() - shared_origin, shared_direction) + q.CommittedRayT());            \
    }

// The distance of a texel of the block, where the shared ray's is `along`: where the texel's direction meets the
// plane hit. A distance that is not of the triangle kept (a miss's, a back face's) is every texel's. A direction
// that leaves the plane, or meets it far off, ends at twice the distance, on the side of the plane the probe is on.
float texel_distance(uint2 texel, float along)
{
    if (!shared_ray || !(abs(along - shared_hit) <= 0.001f + 0.001f * along))
        return along;
    float met = dot(shared_direction, shared_normal);
    float own = dot(probe_direction(texel), shared_normal);
    float part = (met * own > 0.0f) ? min(met / own, 2.0f) : 2.0f;
    return (met == 0.0f) ? along : min(along * part, max(along, 9999.0f));
}
