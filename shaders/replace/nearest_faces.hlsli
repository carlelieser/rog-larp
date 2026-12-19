// nearest_faces.hlsli: the nearest back face and the nearest front face of a ray, for the sites that ask whether a
// point lies inside a wall (the ray meets the back of a triangle before any front): shared by the replacements of
// the probes', the light caches' and the reflections' programs.
//
// The console's walk takes every triangle as non-opaque: its body keeps the least t of the front faces it meets and
// commits the back faces, so the walk shortens to the nearest back face. A host loop over Proceed() for it stops the
// traversal at every triangle along the ray. Here two queries with opaque triangles do it, and the hardware's own
// culling tells the faces apart: the nearest back face, then, only for a ray that has one, the nearest front face.
//
// What the two differ in from the walk:
// - The front's t where there is no back face: the walk's least t, here NO_FACE. The code after these sites reads it
//   only with a back face or the cap flag, but for 0f9382de73901605, f76abe011ea678b3, ca91c1392fd098a4 and
//   d5f6125b52723fc9: their second site hands its bits on to a test against 0, which only a front at t 0 fails.
// - A front face beyond the nearest back face: the console keeps its t where the walk comes to it before that back
//   face, else not. It is always kept here.
// - The cap on the walk's passes: opaque queries run no candidate, so there is no pass to count and the cap flag
//   stays 0: such a ray gets its answer where the console would have given it up.
//
// An instance that turns culling off (D3D12_RAYTRACING_INSTANCE_FLAG_TRIANGLE_CULL_DISABLE) shows both its faces to
// both queries. The first query then may end at a front face, with a back face behind it: that ray alone takes the
// walk's loop, with its count, its cap and its flag. (A winding turned by the instance is the same to the culling
// and to CandidateTriangleFrontFace().)
//
// The query object: a program with other ray queries declares one for all of them and names it in NEAREST_FACES_QUERY
// before the include (RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES, no other flag: the calls here pass theirs). A call writes
// over what it held. Without the name each call has its own.
//
// The committed reads stand under a [branch] only a hit enters, as an Intel card needs them (README "Builds for an
// Intel card"): one form for every build.

#define NO_FACE 1176256512u // 10000.0, what the walk's registers hold before a face

struct NearestFaces
{
    bool back;     // whether the ray meets a back face
    float back_t;  // the nearest one's t (0 without one)
    uint front_t;  // the bits of the nearest front face's t, or NO_FACE
    uint passes;   // the candidates the loop ran
    bool capped;   // whether it stopped at the cap
};

// A ray that is not traced.
NearestFaces no_faces()
{
    NearestFaces f;
    f.back = false;
    f.back_t = 0.0f;
    f.front_t = NO_FACE;
    f.passes = 0u;
    f.capped = false;
    return f;
}

// `cap`: the pass at which the walk stops, before that candidate's body.
NearestFaces nearest_faces(RaytracingAccelerationStructure scene, RayDesc ray, uint cap)
{
    NearestFaces f = no_faces();
#ifndef NEAREST_FACES_QUERY
#define NEAREST_FACES_QUERY q
    RayQuery<RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES> q;
#endif
    NEAREST_FACES_QUERY.TraceRayInline(scene, RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_FRONT_FACING_TRIANGLES | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES,
                     255u, ray);
    NEAREST_FACES_QUERY.Proceed();
    bool front_first = false;
    [branch] if (NEAREST_FACES_QUERY.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
    {
        front_first = NEAREST_FACES_QUERY.CommittedTriangleFrontFace();
        f.back = !front_first;
        f.back_t = front_first ? 0.0f : NEAREST_FACES_QUERY.CommittedRayT();
    }
    [branch] if (f.back)
    {
        NEAREST_FACES_QUERY.TraceRayInline(scene, RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_CULL_BACK_FACING_TRIANGLES | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES,
                         255u, ray);
        NEAREST_FACES_QUERY.Proceed();
        [branch] if (NEAREST_FACES_QUERY.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        {
            // A back face here is one of an instance without culling, and it is the nearest back face: the fronts are
            // beyond it.
            f.front_t = NEAREST_FACES_QUERY.CommittedTriangleFrontFace() ? asuint(NEAREST_FACES_QUERY.CommittedRayT()) : NO_FACE;
        }
    }
    [branch] if (front_first)
    {
        NEAREST_FACES_QUERY.TraceRayInline(scene, RAY_FLAG_FORCE_NON_OPAQUE | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES, 255u, ray);
        while (NEAREST_FACES_QUERY.Proceed())
        {
            f.passes += 1u;
            if (cap <= f.passes)
            {
                f.capped = true;
                NEAREST_FACES_QUERY.Abort();
                break;
            }
            if (NEAREST_FACES_QUERY.CandidateTriangleFrontFace())
            {
                f.front_t = asuint(min(asfloat(f.front_t), NEAREST_FACES_QUERY.CandidateTriangleRayT()));
            }
            else
            {
                NEAREST_FACES_QUERY.CommitNonOpaqueTriangleHit();
            }
        }
        [branch] if (NEAREST_FACES_QUERY.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
        {
            f.back = true;
            f.back_t = NEAREST_FACES_QUERY.CommittedRayT();
        }
    }
    return f;
}
