#pragma once

#include <cstdarg>
#include <cstdint>
#include <cstdlib>
#include <ostream>
#include <new>

constexpr static const uintptr_t CUSTOM_FIELD_IDX_START = 3;

constexpr static const uintptr_t CUSTOM_FIELD_IDX_END = 7;

constexpr static const uintptr_t CXL_ALLOC_MIN_SIZE = (2 << 20);

/// Sentinel meaning "this message has no accociated CXL object".
constexpr static const uint64_t IPC_NO_OFFSET = UINT64_MAX;

constexpr static const uintptr_t MAX_PIPES = 12;

constexpr static const uintptr_t CACHELINE_SIZE = 64;

constexpr static const uintptr_t MAX_HOSTS = 4;

constexpr static const uintptr_t LEADER_ID = 1;

/// A 0 alloc id means that we just dont care which one
constexpr static const uint16_t ALLOC_ID_UNSET = 0;

constexpr static const uintptr_t DEFAULT_RING_CAPACITY = 128;

constexpr static const uintptr_t DEFAULT_SLOT_SIZE = 1;

/// Default segment length for [`ShmSegmentedU64Array`], in `u64` values.
///
/// One bitmap word of the allocator covers 64 of its blocks, so a segment of
/// exactly that size stays on the allocator's fast path and within its
/// single-allocation limit.
constexpr static const uintptr_t SEGMENT_U64S_DEFAULT = ((64 * CXL_ALLOC_MIN_SIZE) / 8);

constexpr static const uintptr_t VEC_DEFAULT_CAPACITY = 1;

constexpr static const uintptr_t DEFAULT_DEVDAX_MEM_SIZE = (256 << 30);

/// Should be created from a pointer created from mmap.
///
/// Once a cacheline is loaded even when just the first byte was accessed the whole line should be present in the cache.
/// So its safe to access any byte when any load has fetched only parts of the line.
struct Cacheline;

struct CXLDev {
  Cacheline *ptr;
  uintptr_t size;
};

using CXLSharedSegmentHandle = void;

using PeerMachineID = uint16_t;

/// A 0 machine id is considered invalid
constexpr static const PeerMachineID MACHINE_ID_INVALID = 0;

extern "C" {

CXLDev open_cxl_daxdev_default();

CXLSharedSegmentHandle *cxl_shared_segment_create(Cacheline *base_cl, uintptr_t size);

void cxl_shared_segment_destroy(CXLSharedSegmentHandle *handle);

uint16_t cxl_shared_segment_id(CXLSharedSegmentHandle *handle);

bool cxl_shared_segment_is_leader(CXLSharedSegmentHandle *handle);

uintptr_t cxl_shared_segment_num_hosts(CXLSharedSegmentHandle *handle);

Cacheline *cxl_shared_segment_next_free_cl(CXLSharedSegmentHandle *handle);

void cxl_shared_segment_barrier_all(CXLSharedSegmentHandle *handle);

}  // extern "C"
