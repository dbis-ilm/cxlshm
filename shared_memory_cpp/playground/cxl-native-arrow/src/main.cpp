#include <cstdlib>
#include <cstring>
#include <iostream>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/memory_pool.h>
#include <arrow/pretty_print.h>
#include <stdexcept>

#include "cxl_arrow_pool.hpp"
#include "cxl_native_arrow.hpp"
#include "shm_cxl.h"
#include "tests.hpp"

/*int main() {
  // CXL Setup
  auto segment = CXLSharedSegment();
  auto start_free_cl = segment.next_free_cl();

  if (segment.is_leader()) {
    segment.bump_alloc_create(start_free_cl, 2 << 20);

    // ----  Test 0 ---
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
}*/

int main() {
  auto segment = CXLSharedSegment();
  auto coordination_cl = segment.next_free_cl();
  auto start = coordination_cl + 1;
  size_t total = 1ULL << 32; // 4GB budget — sum of tests + 10k-loop must fit

  bool leader = segment.is_leader();
  if (leader) {
    segment.bump_alloc_create(start, total);
  }
  segment.barrier_all();
  if (!leader) {
    segment.bump_alloc_attach(start);
  }

  CXLMemoryPool pool(&segment); // both sides, same as before

  int failed = 0;
  for (auto &t : tests()) {
    bool ok = true;
    if (leader) {

      auto batch = t.build(&pool);
      arrow::PrettyPrintOptions po;
      ARROW_CHECK_OK(arrow::PrettyPrint(*batch, po, &std::cout));
      uint64_t h = batch_hash(batch.get());

      Cacheline test_state{.d = {t.id, h, 0, 0, 0, 0, 0, 0}};
      *coordination_cl = test_state;
      range_flush(coordination_cl, 64);
      segment.barrier_all();

      auto ref = cxl_batch::share(batch, &segment, &pool);
      Cacheline cl{.d = {ref, h, 0, 0, 0, 0, 0, 0}};
      segment.broadcast_cacheline(&cl);

      // IPC await results?
    } else {
      try {
        segment.barrier_all();
        auto coord = read_cacheline_sync(coordination_cl);
        if (coord.d[0] != t.id) {
          throw std::runtime_error("Test ID mismatch");
        }

        auto cl = segment.recv_cacheline();

        auto batch = cxl_batch::from_shared(cl.d[0], &segment).ValueOrDie();

        arrow::PrettyPrintOptions po;
        ARROW_CHECK_OK(arrow::PrettyPrint(*batch, po, &std::cout));

        uint64_t h = batch_hash(batch.get());
        if (h != coord.d[1]) {
          throw std::runtime_error("hash mismatch");
        }
      } catch (const std::exception &e) {
        ok = false;
        std::cerr << e.what() << "\n";
      }
      // IPC send result?
    }
    std::cout << (ok ? "PASS " : "FAIL ") << t.name << "\n";
    if (!ok)
      failed++;
  }
  return failed;
}
