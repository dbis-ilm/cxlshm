#ifndef _CXL_ARROW_POOL_H_
#define _CXL_ARROW_POOL_H_

#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/memory_pool.h>

class CXLMemoryPool : public arrow::MemoryPool {
public:
  CXLMemoryPool(CXLSharedSegment *segment) : segment_(segment) {}

  arrow::Status Allocate(int64_t size, int64_t alignment,
                         uint8_t **out) override {
    printf("CXLMemoryPool::Allocate(size=%lu) \n", size);
    auto cls = (size+63)/64;
    auto alloced_mem = segment_->bump_alloc(cls);
    *out = reinterpret_cast<uint8_t *>(alloced_mem);
    if (*out == nullptr) {
      printf("CXLMemoryPool::Allocate(size=%lu) -> OOM\n", size);
      return arrow::Status::OutOfMemory("CXLMemoryPool alloc failed");
    }
    printf("CXLMemoryPool::Allocate(size=%lu) -> %p\n", size, *out);
    bytes_allocated_ += size;
    total_bytes_allocated_ += size;
    num_allocations_ += 1;
    return arrow::Status::OK();
  }

  arrow::Status Reallocate(int64_t old_size, int64_t new_size,
                           int64_t alignment, uint8_t **ptr) override {
    auto alloced_mem = segment_->bump_alloc(new_size);
    auto new_ptr = reinterpret_cast<uint8_t *>(alloced_mem);
    if (new_ptr == nullptr) {
      printf("CXLMemoryPool::Reallocate(size=%lu) -> OOM\n", new_size);
      return arrow::Status::OutOfMemory("CXLMemoryPool realloc failed");
    }
    printf("CXLMemoryPool::Reallocate(ptr=%p, new_size=%lu) -> %p\n", *ptr,
           new_size, new_ptr);
    std::memcpy(new_ptr, *ptr, std::min(old_size, new_size));
    // Could free prev mem but we dont :)
    *ptr = new_ptr;
    bytes_allocated_ += (new_size - old_size);
    total_bytes_allocated_ += new_size;
    num_allocations_ += 1;
    return arrow::Status::OK();
  }

  void Free(uint8_t *buffer, int64_t size, int64_t alignment) override {
    printf("CXLMemoryPool::Free(ptr=%p, size=%lu)\n", buffer, size);
    // we dont to free on a bump alloc for now
    // bytes_allocated_ -= size;
  }

  void Reset() {
    printf("CXLMemoryPool::Reset()\n");
    segment_->bump_alloc_reset();
    bytes_allocated_ = 0;
  }

  int64_t total_bytes_allocated() const override {
    return total_bytes_allocated_;
  }
  int64_t num_allocations() const override { return num_allocations_; }

  // Required
  void ReleaseUnused() override {}
  void PrintStats() override {}

  int64_t bytes_allocated() const override { return bytes_allocated_; }
  int64_t max_memory() const override { return -1; }
  std::string backend_name() const override { return "cxl_shared_mem"; }

private:
  int64_t bytes_allocated_ = 0;
  int64_t total_bytes_allocated_ = 0;
  int64_t num_allocations_ = 0;

  CXLSharedSegment *segment_ = NULL;
};

#endif /* _CXL_ARROW_POOL_H_ */
