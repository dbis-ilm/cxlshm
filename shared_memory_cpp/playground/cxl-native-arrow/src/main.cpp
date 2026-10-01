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

int main() {
  auto segment = CXLSharedSegment();
  auto coordination_cl = segment.next_free_cl();
  auto start = coordination_cl + 1;
  size_t total = 1ULL << 32;

  bool leader = segment.is_leader();
  if (leader) {
    segment.bump_alloc_create(start, total);
  }
  segment.barrier_all();
  if (!leader) {
    segment.bump_alloc_attach(start);
  }

  CXLMemoryPool pool(&segment);

  int failed = 0;
  for (auto &t : tests()) {
    // Init
    if (leader) {
      pool.Reset();
      // Todo some random allocation here?
    }
    segment.barrier_all();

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
