/* Generated with cbindgen. Don't modify this file manually. */

#ifndef _CXL_SHM_CACHLINE_H_
#define _CXL_SHM_CACHLINE_H_

#include <stdint.h>

typedef struct __attribute__((aligned(64))) Cacheline {
  uint64_t d[8];
} Cacheline;

#endif /* _CXL_SHM_CACHLINE_H_ */


#ifndef _SHM_CXL_H_
#define _SHM_CXL_H_

/* Generated with cbindgen:0.29.4 */

#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>

#define CUSTOM_FIELD_IDX_START 3

#define CUSTOM_FIELD_IDX_END 7

#define CACHELINE_SIZE 64

#define MAX_HOSTS 4

#define LEADER_ID 1

/**
 * A 0 alloc id means that we just dont care which one
 */
#define ALLOC_ID_UNSET 0

#define DEFAULT_RING_CAPACITY 128

#define DEFAULT_SLOT_SIZE 1

/**
 * Default segment length for [`ShmSegmentedU64Array`], in `u64` values.
 *
 * One bitmap word of the allocator covers 64 of its blocks, so a segment of
 * exactly that size stays on the allocator's fast path and within its
 * single-allocation limit.
 */
#define SEGMENT_U64S_DEFAULT ((64 * CXL_ALLOC_MIN_SIZE) / 8)

#define VEC_DEFAULT_CAPACITY 1

/**
 * Sentinel meaning "this message has no accociated CXL object".
 */
#define IPC_NO_OFFSET UINT64_MAX

#define MAX_PIPES 12

#define CXL_ALLOC_MIN_SIZE (2 << 20)

#define DEFAULT_DEVDAX_MEM_SIZE (256 << 30)

typedef enum CXLMutexVariant {
  Bakery,
  TournamentPeterson,
} CXLMutexVariant;

typedef enum CXLAllocVariant {
  NoAlloc,
  Bump,
  BitMap,
  LLfree,
} CXLAllocVariant;

typedef enum ReduceOp {
  U64_0_Max,
  U64_0_Min,
} ReduceOp;

typedef struct CXLDev {
  struct Cacheline *ptr;
  uintptr_t size;
} CXLDev;

typedef void CXLSharedSegmentHandle;

typedef struct CXLRBParams {
  uintptr_t capacity;
  uintptr_t slot_size_cl;
} CXLRBParams;

typedef struct CXLIpcOptions {
  uintptr_t hosts;
  struct CXLRBParams rb_opts;
} CXLIpcOptions;

typedef struct PipeOptions {
  struct CXLRBParams rb_opts;
} PipeOptions;

typedef struct MutexOptions {
  enum CXLMutexVariant mutex;
} MutexOptions;

typedef struct NamedPipeOptions {
  uintptr_t pipe_count;
  struct PipeOptions pipe_opts;
  struct MutexOptions lock_opts;
} NamedPipeOptions;

typedef struct ComOptions {
  struct CXLIpcOptions ipc_opts;
  bool include_named_pipes;
  struct NamedPipeOptions named_pipe_options;
} ComOptions;

typedef struct MemOptions {
  uintptr_t size_cl;
  enum CXLAllocVariant alloc;
} MemOptions;

/**
 *Options used when creating a CXL Shared Memomry Segment.
 *
 * If `num_hosts` is not set it will be derived from the CXL_NUM_HOSTS env var if that is set.
 *
 */
typedef struct SharedMemSegmentOptions {
  uintptr_t num_hosts;
  bool use_offset_zero;
  struct ComOptions com;
  struct MemOptions mem;
} SharedMemSegmentOptions;

typedef uint64_t SegmentOffset;

/**
 * Pointer to the CXLMutexImpl struct.
 */
typedef void CXLMutexHandle;

typedef void CXLMemAllocBumpHandle;

typedef uint16_t PeerMachineID;

/**
 * A 0 machine id is considered invalid
 */
#define MACHINE_ID_INVALID 0

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

struct CXLDev open_cxl_daxdev_default(void);

/**
 * Blocks until all expected hosts have joined the creation call.
 *
 * Creates
 * - Header with metadata
 * - barrier
 * - internal lock
 * -
 */
CXLSharedSegmentHandle *cxl_shared_segment_create(struct Cacheline *base_cl,
                                                  uintptr_t size,
                                                  struct SharedMemSegmentOptions opts);

void cxl_shared_segment_destroy(CXLSharedSegmentHandle *handle);

uint16_t cxl_shared_segment_id(CXLSharedSegmentHandle *handle);

bool cxl_shared_segment_is_leader(CXLSharedSegmentHandle *handle);

uintptr_t cxl_shared_segment_num_hosts(CXLSharedSegmentHandle *handle);

struct Cacheline *cxl_shared_segment_next_free_cl(CXLSharedSegmentHandle *handle);

SegmentOffset cxl_shared_segment_ptr_to_offset(CXLSharedSegmentHandle *handle,
                                               struct Cacheline *ptr);

struct Cacheline *cxl_shared_segment_offset_to_ptr(CXLSharedSegmentHandle *handle,
                                                   SegmentOffset offset);

struct Cacheline cxl_read_cacheline_sync(const struct Cacheline *addr);

void cxl_shared_segment_flush_range(const void *ptr, uintptr_t len_bytes);

void cxl_shared_segment_flush_range_sync(const void *ptr, uintptr_t len_bytes);

void cxl_shared_segment_invalidate_range(const void *ptr, uintptr_t len_bytes);

void cxl_shared_segment_invalidate_range_sync(const void *ptr, uintptr_t len_bytes);

void cxl_shared_segment_barrier_all(CXLSharedSegmentHandle *handle);

/**
 * Sends a IPC message to all expected hosts
 */
void cxl_shared_segment_ipc_broadcast_cl(CXLSharedSegmentHandle *handle,
                                         const struct Cacheline *payload);

/**
 * Blocks until any message has been recieved
 */
struct Cacheline cxl_shared_segment_ipc_recv_cl(CXLSharedSegmentHandle *handle);

/**
 *
 */
struct Cacheline cxl_shared_segment_all_reduce(CXLSharedSegmentHandle *handle,
                                               struct Cacheline *base_cl,
                                               struct Cacheline local,
                                               enum ReduceOp op);

/**
 * Creates a lock at the given address.
 * Destructive as we dont check if anything is at the location.
 */
CXLMutexHandle *cxl_mutex_create(struct Cacheline *base_cl, uintptr_t num_hosts);

void cxl_mutex_destroy(CXLMutexHandle *mutex_handle);

/**
 * Expects a lock at the given address.
 * Returns NULL if address does not point to the expected struct.
 * Returns a valid host local address otherwise.
 */
CXLMutexHandle *cxl_mutex_from_cl(struct Cacheline *base_cl);

/**
 * Blocking mutex lock
 */
void cxl_mutex_lock(CXLMutexHandle *mutex_handle);

/**
 * Mutex unlock
 */
void cxl_mutex_unlock(CXLMutexHandle *mutex_handle);

/**
 * Allocates `cachelines` of cachelines if able. Returns a non zero address on success.
 *
 * NOTE If the segment was not configured with memory management options this call will panic.
 */
struct Cacheline *cxl_shared_segment_cl_alloc(CXLSharedSegmentHandle *handle, uintptr_t cachelines);

/**
 * Frees the given pointer.
 *
 * NOTE If the segment was not configured with memory management options this call will panic.
 */
void cxl_shared_segment_cl_free(CXLSharedSegmentHandle *handle, struct Cacheline *ptr);

/**
 * Turns the given memory range in bytes starting from base_cl into allocateable memory using the cxl_mm_bump_* API.
 */
CXLMemAllocBumpHandle *cxl_mm_bump_create(struct Cacheline *base_cl,
                                          uintptr_t size);

/**
 * Expects a CXLBumpAlloc at base_cl creating a valid handle on success.
 */
CXLMemAllocBumpHandle *cxl_mm_bump_attach(struct Cacheline *base_cl);

/**
 * Allocate `cachelines` of memory if able.
 */
struct Cacheline *cxl_mm_bump_alloc(CXLMemAllocBumpHandle *handle, uintptr_t cachelines);

/**
 * Reset all allocated memory.
 */
void cxl_mm_bump_reset(CXLMemAllocBumpHandle *handle);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* _SHM_CXL_H_ */
