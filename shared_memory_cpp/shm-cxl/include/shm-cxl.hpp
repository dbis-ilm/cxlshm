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

SharedMemSegmentOptions CXLSharedSegmentDefaultOptions();

class CXLSharedSegment {
public:
  CXLSharedSegment(SharedMemSegmentOptions);
  CXLSharedSegment(Cacheline*, SharedMemSegmentOptions);
  ~CXLSharedSegment();

  uintptr_t id();
  uintptr_t idx();
  bool is_leader();
  uintptr_t num_hosts();
  Cacheline *next_free_cl();
  void barrier_all();

  // Offset conversion
  SegmentOffset to_offset(Cacheline *);
  Cacheline *to_ptr(SegmentOffset);

  // Generic Allocator
  Cacheline* cl_alloc(uint64_t);
  void cl_free(Cacheline*);

  // IPC
  void broadcast_cacheline(Cacheline *);
  Cacheline recv_cacheline();

  // Reduce
  Cacheline all_reduce_min(Cacheline*, Cacheline);

private:
  CXLSharedSegmentHandle *handle_ = NULL;
};
