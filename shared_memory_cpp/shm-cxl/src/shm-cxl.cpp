// shm-cxl.cpp

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <shm-cxl.hpp>
#include <shm_cxl.h>

// Primitives
Cacheline read_cacheline_sync(Cacheline *ptr) {
  return cxl_read_cacheline_sync(ptr);
}

void range_flush(void *ptr, uint64_t len) {
  cxl_shared_segment_flush_range(ptr, len);
}
void range_flush_sync(void *ptr, uint64_t len) {
  cxl_shared_segment_flush_range_sync(ptr, len);
}
void range_invalidate(void *ptr, uint64_t len) {
  cxl_shared_segment_invalidate_range(ptr, len);
}
void range_invalidate_sync(void *ptr, uint64_t len) {
  cxl_shared_segment_invalidate_range_sync(ptr, len);
}

void print_cachelines(const uint8_t *data, size_t len) {
  constexpr size_t CL = 64;

  for (size_t off = 0; off < len; off += CL) {
    size_t n = std::min(CL, len - off);

    printf("[%4zu] ", off);
    for (size_t i = 0; i < n; ++i)
      printf("%02x ", data[off + i]);
    printf("\n");
  }
}
void print_cachelines(const uint64_t *data, size_t n) {
  constexpr size_t WORDS_PER_CL = 64 / sizeof(uint64_t);

  for (size_t i = 0; i < n; i += WORDS_PER_CL) {
    size_t count = std::min(WORDS_PER_CL, n - i);

    printf("[%4zu] ", i * sizeof(uint64_t));
    for (size_t j = 0; j < count; ++j)
      printf("%016lx ", data[i + j]);
    printf("\n");
  }
}

SharedMemSegmentOptions CXLSharedSegmentDefaultOptions() {
  return cxl_shared_segment_default_options();
}

// Segment specifics

// options must be valid: num_hosts != 0 and mem.alloc != NoAlloc, else the
// segment constructor panics. A zeroed SharedMemSegmentOptions{} is invalid.
// If `CXL_SHM_USE_LOCAL_DRAM` is set we open a local allocation instead of CXL
// Shared Memory.
CXLSharedSegment::CXLSharedSegment(SharedMemSegmentOptions options) {
  const char *v = std::getenv("CXL_SHM_USE_LOCAL_DRAM");
  const CXLDev dev = v != nullptr ? open_host_memory_as_daxdev(options)
                                  : open_cxl_daxdev();
  options.size = dev.size;
  handle_ = cxl_shared_segment_create(dev.ptr, options);
}

CXLSharedSegment::CXLSharedSegment(Cacheline *base, SharedMemSegmentOptions options) {
  options.size = options.mem.size_cl * 64;
  handle_ = cxl_shared_segment_create(base, options);
}

CXLSharedSegment::~CXLSharedSegment() { cxl_shared_segment_destroy(handle_); }

uintptr_t CXLSharedSegment::id() { return cxl_shared_segment_id(handle_); }
uintptr_t CXLSharedSegment::idx() { return cxl_shared_segment_idx(handle_); }
bool CXLSharedSegment::is_leader() {
  return cxl_shared_segment_is_leader(handle_);
}
uintptr_t CXLSharedSegment::num_hosts() {
  return cxl_shared_segment_num_hosts(handle_);
}
Cacheline *CXLSharedSegment::next_free_cl() {
  return cxl_shared_segment_next_free_cl(handle_);
}

void CXLSharedSegment::barrier_all() {
  cxl_shared_segment_barrier_all(handle_);
}

// Offset conversion
SegmentOffset CXLSharedSegment::to_offset(Cacheline *cl) {
  return cxl_shared_segment_ptr_to_offset(handle_, cl);
}
Cacheline *CXLSharedSegment::to_ptr(SegmentOffset offset) {
  return cxl_shared_segment_offset_to_ptr(handle_, offset);
}

Cacheline *CXLSharedSegment::cl_alloc(uint64_t cacheline_count) {
  return cxl_shared_segment_cl_alloc(handle_, cacheline_count);
}
void CXLSharedSegment::cl_free(Cacheline *cl_ptr) {
  cxl_shared_segment_cl_free(handle_, cl_ptr);
}

// IPC
void CXLSharedSegment::broadcast_cacheline(Cacheline *cl) {
  cxl_shared_segment_ipc_broadcast_cl(handle_, cl);
}

Cacheline CXLSharedSegment::recv_cacheline() {
  return cxl_shared_segment_ipc_recv_cl(handle_);
}

// Reduce
Cacheline CXLSharedSegment::all_reduce_min(Cacheline *base_cl,
                                           Cacheline local) {
  return cxl_shared_segment_all_reduce(handle_, base_cl, local, U64_0_Min);
}
