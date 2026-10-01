#include <cstdlib>
#include <cstring>
#include <iostream>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/memory_pool.h>
#include <arrow/pretty_print.h>

#include "cxl_arrow_pool.hpp"
#include "cxl_native_arrow.hpp"
#include "shm_cxl.h"

int main() {
  // CXL Setup
  auto segment = CXLSharedSegment();
  auto start_free_cl = segment.next_free_cl();

  if (segment.is_leader()) {
    segment.bump_alloc_create(start_free_cl, 2 << 20);
    segment.barrier_all();

    CXLMemoryPool cxl_shared_pool(&segment);

    // Create arrow struct on CXL
    auto schema = arrow::schema({arrow::field("value", arrow::int64())});
    arrow::Int64Builder builder(&cxl_shared_pool);
    if (!builder.AppendValues({1, 2, 3, 4, 5}).ok()) {
      std::cerr << "append failed\n";
      return 1;
    }
    std::shared_ptr<arrow::Array> array;
    if (!builder.Finish(&array).ok()) {
      std::cerr << "finish failed\n";
      return 1;
    }
    std::cout << "bytes via pool: " << cxl_shared_pool.bytes_allocated() << " total allocations: " << cxl_shared_pool.num_allocations() << std::endl;

    auto batch = arrow::RecordBatch::Make(schema, array->length(), {array});

    arrow::PrettyPrintOptions po;
    ARROW_CHECK_OK(arrow::PrettyPrint(*batch, po, &std::cout));

    auto ref = cxl_batch::share(batch, &segment, &cxl_shared_pool);

    Cacheline cl{};
    cl.d[0] = ref;

    segment.broadcast_cacheline(&cl);

    segment.barrier_all();
  } else {
    segment.barrier_all();
    segment.bump_alloc_attach(start_free_cl);

    auto offset = segment.recv_cacheline();

    auto batch = cxl_batch::from_shared(offset.d[0], &segment).ValueOrDie();

    // Read from CXL
    arrow::PrettyPrintOptions po;
    ARROW_CHECK_OK(arrow::PrettyPrint(*batch, po, &std::cout));

    segment.barrier_all();
  }

  // Compute something

  return 0;
}
