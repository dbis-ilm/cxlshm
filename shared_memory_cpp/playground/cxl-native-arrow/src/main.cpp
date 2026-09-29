#include <cstdlib>
#include <cstring>
#include <iostream>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/memory_pool.h>

class CXLMemoryPool : public arrow::MemoryPool {
public:
  CXLMemoryPool(CXLSharedSegment *segment) { segment_ = segment; }

  arrow::Status Allocate(int64_t size, int64_t alignment,
                         uint8_t **out) override {
    std::cout << "Allocate " << size << std::endl;
    *out = static_cast<uint8_t *>(segment_->bump_alloc(size));
    if (*out == nullptr) {
      return arrow::Status::OutOfMemory("CXLMemoryPool alloc failed");
    }
    bytes_allocated_ += size;
    total_bytes_allocated_ += size;
    num_allocations_ += 1;
    return arrow::Status::OK();
  }

  arrow::Status Reallocate(int64_t old_size, int64_t new_size,
                           int64_t alignment, uint8_t **ptr) override {
    std::cout << "Reallocate " << new_size << std::endl;
    auto new_ptr = static_cast<uint8_t *>(segment_->bump_alloc(new_size));
    if (new_ptr == nullptr) {
      return arrow::Status::OutOfMemory("CXLMemoryPool realloc failed");
    }
    std::memcpy(new_ptr, *ptr, std::min(old_size, new_size));
    // Could free prev mem but we dont :)
    *ptr = new_ptr;
    bytes_allocated_ += (new_size - old_size);
    total_bytes_allocated_ += new_size;
    num_allocations_ += 1;
    return arrow::Status::OK();
  }

  void Free(uint8_t *buffer, int64_t size, int64_t alignment) override {
    std::cout << "Want to free " << buffer << std::endl;
    // std::free(buffer);
    bytes_allocated_ -= size;
  }

  int64_t total_bytes_allocated() const override {
    return total_bytes_allocated_;
  }
  int64_t num_allocations() const override { return num_allocations_; }

  // Have default no-op impls in base class — override optional, included for
  // completeness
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

int main() {
  // CXL Setup
  auto segment = CXLSharedSegment();
  auto start_free_cl = segment.next_free_cl();

  if (segment.is_leader()) {
    segment.bump_alloc_create(start_free_cl, 2 << 20);
    segment.barrier_all();

    CXLMemoryPool pool(&segment);

    // Create arrow struct on CXL
    auto schema = arrow::schema({arrow::field("value", arrow::int64())});
    arrow::Int64Builder builder(&pool);
    if (!builder.AppendValues({1, 2, 3, 4, 5}).ok()) {
      std::cerr << "append failed\n";
      return 1;
    }
    std::shared_ptr<arrow::Array> array;
    if (!builder.Finish(&array).ok()) {
      std::cerr << "finish failed\n";
      return 1;
    }
    std::cout << "bytes via pool: " << pool.bytes_allocated() << "\n";
    std::cout << "total allocations: " << pool.num_allocations() << "\n";

    auto batch = arrow::RecordBatch::Make(schema, array->length(), {array});

    std::cout << "rows: " << batch->num_rows() << "\n";
  } else {
    segment.barrier_all();
    segment.bump_alloc_attach(start_free_cl);

    // Read from CXL
    // std::cout << "rows: " << batch->num_rows() << "\n";

    // TODO
  }

  // Compute something

  return 0;
}
