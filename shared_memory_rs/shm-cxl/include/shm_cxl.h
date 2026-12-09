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

#define METADATA_SIZE_CL 1

/**
 * Atm we cant implement CXLObject or the Config variant for this object.
 */
#define CXLSharedStateHeader_SIZE_CL 1

#define CACHELINE_SIZE 64

#define MAX_HOSTS 4

#define LEADER_ID 1

/**
 * A 0 alloc id means that we just dont care which one
 */
#define ALLOC_ID_UNSET 0

#define CXL_PREFETCHS_MAGIC_NOP 4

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

#define PetersonLightLock_SIZE_CL 3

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

typedef uint16_t PeerMachineID;

typedef struct MutexOptions {
  enum CXLMutexVariant mutex;
} MutexOptions;

typedef struct CXLRBParams {
  uintptr_t capacity;
  uintptr_t slot_size_cl;
} CXLRBParams;

typedef struct CXLIpcOptions {
  struct CXLRBParams rb_opts;
} CXLIpcOptions;

typedef struct PipeOptions {
  struct CXLRBParams rb_opts;
} PipeOptions;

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
  uintptr_t size;
  PeerMachineID preferred_machine_id;
  struct MutexOptions mutex;
  struct ComOptions com;
  struct MemOptions mem;
} SharedMemSegmentOptions;

typedef void CXLSharedSegmentHandle;

typedef uint64_t SegmentOffset;

/**
 * Pointer to the CXLMutexImpl struct.
 */
typedef void CXLMutexHandle;

/**
 * A 0 machine id is considered invalid
 */
#define MACHINE_ID_INVALID 0

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

struct CXLDev open_cxl_daxdev(void);

struct CXLDev open_host_memory_as_daxdev(struct SharedMemSegmentOptions opts);

struct SharedMemSegmentOptions cxl_shared_segment_default_options(void);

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
                                                  struct SharedMemSegmentOptions opts);

void cxl_shared_segment_destroy(CXLSharedSegmentHandle *handle);

uintptr_t cxl_shared_segment_id(CXLSharedSegmentHandle *handle);

uintptr_t cxl_shared_segment_idx(CXLSharedSegmentHandle *handle);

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
CXLMutexHandle *cxl_mutex_create(CXLSharedSegmentHandle *handle, struct Cacheline *base_cl);

/**
 * Expects a lock at the given address.
 * Returns a valid host local address and panics otherwise.
 */
CXLMutexHandle *cxl_mutex_from_cl(CXLSharedSegmentHandle *handle, struct Cacheline *base_cl);

void cxl_mutex_destroy(CXLMutexHandle *mutex_handle);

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

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* _SHM_CXL_H_ */
