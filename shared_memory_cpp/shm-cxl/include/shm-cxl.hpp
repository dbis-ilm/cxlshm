// shm-cxl.hpp

#pragma once

#include <cstdint>
#include <shm_cxl.h>

// Primitives
Cacheline read_cacheline_sync(Cacheline *ptr);
void range_flush(void *, uint64_t);
void range_flush_sync(void *, uint64_t);
void range_invalidate(void *, uint64_t);
void range_invalidate_sync(void *, uint64_t);

void print_cachelines(const uint8_t*, size_t);
void print_cachelines(const uint64_t*, size_t);

class CXLSharedSegment {
public:
  CXLSharedSegment(SharedMemSegmentOptions);
  ~CXLSharedSegment();

  uint16_t id();
  bool is_leader();
  uintptr_t num_hosts();
  Cacheline *next_free_cl();
  void barrier_all();

  // Offset conversion
  SegmentOffset to_offset(Cacheline *);
  Cacheline *to_ptr(SegmentOffset);

  // Bump Allocator
  void bump_alloc_create(Cacheline *, uint64_t);
  void bump_alloc_attach(Cacheline *);
  Cacheline *bump_alloc(uint64_t);
  void bump_alloc_reset();

  // IPC
  void broadcast_cacheline(Cacheline *);
  Cacheline recv_cacheline();

  // Reduce
  Cacheline all_reduce_min(Cacheline*, Cacheline);

private:
  CXLSharedSegmentHandle *handle_ = NULL;
  CXLMemAllocBumpHandle *bump_handle_ = NULL;
};
