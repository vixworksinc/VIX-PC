#ifndef LARP_VIEW_HEAP_LAYOUT_INCLUDED
#define LARP_VIEW_HEAP_LAYOUT_INCLUDED

// The build supplies the descriptor count for each installed variant.
// Match descriptor::host::title_end and its reserved single and staged regions.
#ifndef LARP_VIEW_HEAP_SIZE
#define LARP_VIEW_HEAP_SIZE 1000000u
#endif
static const uint NULL_SLOT = LARP_VIEW_HEAP_SIZE - 1u;
static const uint TITLE_LIMIT = NULL_SLOT - 1u - (1u << 17u) - (1u << 18u);
static const uint HEAP_VIEW_SLOT = TITLE_LIMIT + 1u;

// LARP_NO_RT (the build's no-rt variants, for cards without DXR tier 1.1): every RayQuery
// is this stand-in, whose rays all miss. Nothing then reads a structure, so the shader
// declares none and needs no ray tracing. Miss values are a real query's.
#ifdef LARP_NO_RT
template<uint Flags> struct LarpMissQuery {
    float tmax;
    void TraceRayInline(RaytracingAccelerationStructure s, uint flags, uint mask, RayDesc ray) { tmax = ray.TMax; }
    bool Proceed() { return false; }
    void Abort() {}
    void CommitNonOpaqueTriangleHit() {}
    uint CandidateType() { return 0u; }
    uint CandidateGeometryIndex() { return 0u; }
    uint CandidateInstanceContributionToHitGroupIndex() { return 0u; }
    uint CandidateInstanceID() { return 0u; }
    uint CandidateInstanceIndex() { return 0u; }
    uint CandidatePrimitiveIndex() { return 0u; }
    float2 CandidateTriangleBarycentrics() { return float2(0.0f, 0.0f); }
    bool CandidateTriangleFrontFace() { return false; }
    float CandidateTriangleRayT() { return tmax; }
    uint CommittedStatus() { return 0u; } // COMMITTED_NOTHING
    uint CommittedGeometryIndex() { return 0u; }
    uint CommittedInstanceContributionToHitGroupIndex() { return 0u; }
    uint CommittedInstanceID() { return 0u; }
    uint CommittedInstanceIndex() { return 0u; }
    uint CommittedPrimitiveIndex() { return 0u; }
    float3x4 CommittedObjectToWorld3x4() { return float3x4(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0); }
    float CommittedRayT() { return tmax; }
    float2 CommittedTriangleBarycentrics() { return float2(0.0f, 0.0f); }
    bool CommittedTriangleFrontFace() { return false; }
};
#define RayQuery LarpMissQuery
#endif

#endif
