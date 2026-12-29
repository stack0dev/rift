// What Metal needs before a shader that wgsl.rift wrote: the functions of WGSL with the names of WGSL.
#include <metal_stdlib>
#include <metal_atomic>
#include <metal_raytracing>
#pragma clang diagnostic ignored "-Wparentheses-equality"
using namespace metal;
using namespace metal::raytracing;

// --- Values ---

template <typename T> T wgsl_select(T no, T yes, bool test) { return test ? yes : no; }
template <typename T, int N> vec<T, N> wgsl_select(vec<T, N> no, vec<T, N> yes, vec<bool, N> test) { return select(no, yes, test); }
template <typename T, typename... More> array<T, 1 + sizeof...(More)> wgsl_array(T first, More... more) {
    return array<T, 1 + sizeof...(More)>{{first, T(more)...}};
}
inline uint wgsl_pack2x16float(float2 v) { return as_type<uint>(half2(v)); }
inline float2 wgsl_unpack2x16float(uint v) { return float2(as_type<half2>(v)); }
template <typename T> T radians(T v) { return v * 0.017453292519943295f; }
template <typename T> T degrees(T v) { return v * 57.29577951308232f; }
inline uint firstTrailingBit(uint v) { return v == 0 ? 0xffffffffu : ctz(v); }
inline uint firstLeadingBit(uint v) { return v == 0 ? 0xffffffffu : 31u - clz(v); }
// For a number below 0 this is the highest bit that is 0.
inline int firstLeadingBit(int v) { return int(firstLeadingBit(uint(v < 0 ? ~v : v))); }

// --- Textures ---

template <access A> uint2 textureDimensions(texture2d<float, A> t) { return uint2(t.get_width(), t.get_height()); }
template <access A> uint2 textureDimensions(texture2d<uint, A> t) { return uint2(t.get_width(), t.get_height()); }
template <access A> uint2 textureDimensions(texture2d_array<float, A> t) { return uint2(t.get_width(), t.get_height()); }
template <access A> uint3 textureDimensions(texture3d<float, A> t) { return uint3(t.get_width(), t.get_height(), t.get_depth()); }
inline uint2 textureDimensions(depth2d<float> t) { return uint2(t.get_width(), t.get_height()); }
inline uint2 textureDimensions(depth2d_array<float> t) { return uint2(t.get_width(), t.get_height()); }
inline uint2 textureDimensions(texturecube<float> t) { return uint2(t.get_width(), t.get_height()); }
template <typename T, typename L> uint2 textureDimensions(texture2d<T> t, L at) { return uint2(t.get_width(uint(at)), t.get_height(uint(at))); }
template <typename T> uint textureNumLevels(T t) { return t.get_num_mip_levels(); }
template <typename T> uint textureNumLayers(T t) { return t.get_array_size(); }

template <typename T, access A, typename P> vec<T, 4> textureLoad(texture2d<T, A> t, vec<P, 2> p) { return t.read(uint2(p)); }
template <typename T, access A, typename P> vec<T, 4> textureLoad(texture3d<T, A> t, vec<P, 3> p) { return t.read(uint3(p)); }
template <typename T, access A, typename P, typename I> vec<T, 4> textureLoad(texture2d_array<T, A> t, vec<P, 2> p, I layer) { return t.read(uint2(p), uint(layer)); }
template <typename T, typename P, typename L> vec<T, 4> textureLoad(texture2d<T> t, vec<P, 2> p, L at) { return t.read(uint2(p), uint(at)); }
template <typename T, typename P, typename L> vec<T, 4> textureLoad(texture3d<T> t, vec<P, 3> p, L at) { return t.read(uint3(p), uint(at)); }
template <typename T, typename P, typename I, typename L> vec<T, 4> textureLoad(texture2d_array<T> t, vec<P, 2> p, I layer, L at) { return t.read(uint2(p), uint(layer), uint(at)); }
template <typename P, typename L> float textureLoad(depth2d<float> t, vec<P, 2> p, L at) { return t.read(uint2(p), uint(at)); }
template <typename P, typename I, typename L> float textureLoad(depth2d_array<float> t, vec<P, 2> p, I layer, L at) { return t.read(uint2(p), uint(layer), uint(at)); }

template <typename T, access A, typename P> void textureStore(texture2d<T, A> t, vec<P, 2> p, vec<T, 4> v) { t.write(v, uint2(p)); }
template <typename T, access A, typename P> void textureStore(texture3d<T, A> t, vec<P, 3> p, vec<T, 4> v) { t.write(v, uint3(p)); }
template <typename T, access A, typename P, typename I> void textureStore(texture2d_array<T, A> t, vec<P, 2> p, I layer, vec<T, 4> v) { t.write(v, uint2(p), uint(layer)); }

inline float4 textureSample(texture2d<float> t, sampler s, float2 uv) { return t.sample(s, uv); }
inline float4 textureSample(texture3d<float> t, sampler s, float3 uv) { return t.sample(s, uv); }
inline float4 textureSample(texturecube<float> t, sampler s, float3 uv) { return t.sample(s, uv); }
template <typename I> float4 textureSample(texture2d_array<float> t, sampler s, float2 uv, I layer) { return t.sample(s, uv, uint(layer)); }
inline float4 textureSampleBias(texture2d<float> t, sampler s, float2 uv, float more) { return t.sample(s, uv, bias(more)); }
template <typename I> float4 textureSampleBias(texture2d_array<float> t, sampler s, float2 uv, I layer, float more) { return t.sample(s, uv, uint(layer), bias(more)); }
inline float4 textureSampleLevel(texture2d<float> t, sampler s, float2 uv, float at) { return t.sample(s, uv, level(at)); }
inline float4 textureSampleLevel(texture3d<float> t, sampler s, float3 uv, float at) { return t.sample(s, uv, level(at)); }
inline float4 textureSampleLevel(texturecube<float> t, sampler s, float3 uv, float at) { return t.sample(s, uv, level(at)); }
template <typename I> float4 textureSampleLevel(texture2d_array<float> t, sampler s, float2 uv, I layer, float at) { return t.sample(s, uv, uint(layer), level(at)); }
template <typename L> float textureSampleLevel(depth2d<float> t, sampler s, float2 uv, L at) { return t.sample(s, uv, level(float(at))); }
inline float4 textureSampleGrad(texture2d<float> t, sampler s, float2 uv, float2 dx, float2 dy) { return t.sample(s, uv, gradient2d(dx, dy)); }
template <typename I> float4 textureSampleGrad(texture2d_array<float> t, sampler s, float2 uv, I layer, float2 dx, float2 dy) { return t.sample(s, uv, uint(layer), gradient2d(dx, dy)); }
inline float textureSampleCompare(depth2d<float> t, sampler s, float2 uv, float z) { return t.sample_compare(s, uv, z); }
inline float textureSampleCompareLevel(depth2d<float> t, sampler s, float2 uv, float z) { return t.sample_compare(s, uv, z, level(0)); }
template <typename I> float textureSampleCompare(depth2d_array<float> t, sampler s, float2 uv, I layer, float z) { return t.sample_compare(s, uv, uint(layer), z); }
template <typename I> float textureSampleCompareLevel(depth2d_array<float> t, sampler s, float2 uv, I layer, float z) { return t.sample_compare(s, uv, uint(layer), z, level(0)); }
inline float4 textureGather(int part, texture2d<float> t, sampler s, float2 uv) {
    switch (part) {
    case 0: return t.gather(s, uv, int2(0), component::x);
    case 1: return t.gather(s, uv, int2(0), component::y);
    case 2: return t.gather(s, uv, int2(0), component::z);
    default: return t.gather(s, uv, int2(0), component::w);
    }
}
inline float4 textureGather(depth2d<float> t, sampler s, float2 uv) { return t.gather(s, uv); }
template <typename I> float4 textureGather(depth2d_array<float> t, sampler s, float2 uv, I layer) { return t.gather(s, uv, uint(layer)); }
template <typename I> float4 textureGatherCompare(depth2d_array<float> t, sampler s, float2 uv, I layer, float z) { return t.gather_compare(s, uv, uint(layer), z); }

// --- Memory that threads share ---

#define WGSL_ATOMICS(SPACE, KIND, NUMBER) \
    inline NUMBER atomicLoad(SPACE KIND *p) { return atomic_load_explicit(p, memory_order_relaxed); } \
    inline void atomicStore(SPACE KIND *p, NUMBER v) { atomic_store_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicAdd(SPACE KIND *p, NUMBER v) { return atomic_fetch_add_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicSub(SPACE KIND *p, NUMBER v) { return atomic_fetch_sub_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicMax(SPACE KIND *p, NUMBER v) { return atomic_fetch_max_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicMin(SPACE KIND *p, NUMBER v) { return atomic_fetch_min_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicAnd(SPACE KIND *p, NUMBER v) { return atomic_fetch_and_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicOr(SPACE KIND *p, NUMBER v) { return atomic_fetch_or_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicXor(SPACE KIND *p, NUMBER v) { return atomic_fetch_xor_explicit(p, v, memory_order_relaxed); } \
    inline NUMBER atomicExchange(SPACE KIND *p, NUMBER v) { return atomic_exchange_explicit(p, v, memory_order_relaxed); }
WGSL_ATOMICS(device, atomic_uint, uint)
WGSL_ATOMICS(device, atomic_int, int)
WGSL_ATOMICS(threadgroup, atomic_uint, uint)
WGSL_ATOMICS(threadgroup, atomic_int, int)
inline void workgroupBarrier() { threadgroup_barrier(mem_flags::mem_threadgroup); }
inline void storageBarrier() { threadgroup_barrier(mem_flags::mem_device); }
inline void textureBarrier() { threadgroup_barrier(mem_flags::mem_texture); }

// --- Rays: not in WGSL yet, so these have the names of the proposal that Dawn and wgpu follow ---

struct RayDesc {
    uint flags; // 1 takes each triangle as opaque, 4 ends at the first hit
    uint cull_mask;
    float t_min;
    float t_max;
    float3 origin;
    float3 dir;
};
struct RayIntersection {
    uint kind; // 0 for no hit, 1 for a triangle
    float t;
    uint instance_custom_data;
    uint instance_index;
    uint geometry_index;
    uint primitive_index;
    float2 barycentrics;
    bool front_face;
};
typedef intersection_query<triangle_data, instancing> RayQuery;
inline void rayQueryInitialize(thread RayQuery *query, instance_acceleration_structure scene, RayDesc r) {
    intersection_params how;
    how.assume_geometry_type(geometry_type::triangle);
    if (r.flags & 1u) how.force_opacity(forced_opacity::opaque);
    how.accept_any_intersection((r.flags & 4u) != 0);
    query->reset(ray(r.origin, r.dir, r.t_min, r.t_max), scene, r.cull_mask, how);
}
inline bool rayQueryProceed(thread RayQuery *query) { return query->next(); }
inline void rayQueryConfirmIntersection(thread RayQuery *query) { query->commit_triangle_intersection(); }
inline RayIntersection rayQueryGetCommittedIntersection(thread RayQuery *query) {
    RayIntersection hit = {};
    if (query->get_committed_intersection_type() != intersection_type::triangle) return hit;
    hit.kind = 1;
    hit.t = query->get_committed_distance();
    hit.instance_custom_data = query->get_committed_user_instance_id();
    hit.instance_index = query->get_committed_instance_id();
    hit.geometry_index = query->get_committed_geometry_id();
    hit.primitive_index = query->get_committed_primitive_id();
    hit.barycentrics = query->get_committed_triangle_barycentric_coord();
    hit.front_face = query->is_committed_triangle_front_facing();
    return hit;
}
inline RayIntersection rayQueryGetCandidateIntersection(thread RayQuery *query) {
    RayIntersection hit = {};
    hit.kind = 1;
    hit.t = query->get_candidate_triangle_distance();
    hit.instance_custom_data = query->get_candidate_user_instance_id();
    hit.instance_index = query->get_candidate_instance_id();
    hit.geometry_index = query->get_candidate_geometry_id();
    hit.primitive_index = query->get_candidate_primitive_id();
    hit.barycentrics = query->get_candidate_triangle_barycentric_coord();
    hit.front_face = query->is_candidate_triangle_front_facing();
    return hit;
}
#line 1
