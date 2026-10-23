#include <chrono>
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

void timed_section(std::chrono::time_point<std::chrono::steady_clock> t0,
                   std::string name) {
  double ms = std::chrono::duration<double, std::milli>(
                  std::chrono::steady_clock::now() - t0)
                  .count();
  std::cout << name << " took " << std::fixed << ms << " ms" << std::endl;
}

int main() {
  auto expected_hosts = 2;

  auto opts = SharedMemSegmentOptions{};
  opts.num_hosts = expected_hosts;
  opts.mem.alloc = CXLAllocVariant::Bump;
  auto segment = CXLSharedSegment(opts);
  // cacheline to coordinate
  auto coordination_cl = segment.next_free_cl();
  // a few cachelines for reduction
  auto reduction_cl = coordination_cl + 1;
  // The rest
  auto start = coordination_cl + 10;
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
    Cacheline global_result;
    std::shared_ptr<arrow::RecordBatch> batch;
    auto t0 = std::chrono::steady_clock::now();

    if (leader) {
      // --- Build step
      batch = t.build(&pool);
      timed_section(t0, "Build");

      // --- Verify
      uint64_t h = batch_hash(batch.get());
      timed_section(t0, "verify");

      // --- Share prep
      Cacheline test_state{.d = {t.id, h, 0, 0, 0, 0, 0, 0}};
      *coordination_cl = test_state;
      range_flush(coordination_cl, 64);
      segment.barrier_all();
      timed_section(t0, "share prep");

      // --- Share
      auto ref = cxl_batch::share(batch, &segment, &pool);
      Cacheline cl{.d = {ref, h, 0, 0, 0, 0, 0, 0}};
      segment.broadcast_cacheline(&cl);
      timed_section(t0, "share");

      // --- AllReduce result
    global_result =
          segment.all_reduce_min(reduction_cl, {.d = {ok, 0, 0, 0, 0, 0, 0, 0}});
    } else {
      try {
        // -- Await sync
        segment.barrier_all();
        auto coord = read_cacheline_sync(coordination_cl);
        if (coord.d[0] != t.id) {
          throw std::runtime_error("Test ID mismatch");
        }
        timed_section(t0, "await sync");

        // -- Msg await
        auto cl = segment.recv_cacheline();
        timed_section(t0, "msg await");

        // --- From shared
        batch = cxl_batch::from_shared(cl.d[0], &segment).ValueOrDie();
        timed_section(t0, "from shared");

        // --- Verify
        uint64_t h = batch_hash(batch.get());
        timed_section(t0, "verify");
        if (h != coord.d[1]) {
          throw std::runtime_error("hash mismatch");
        }
      } catch (const std::exception &e) {
        ok = false;
        std::cerr << e.what() << "\n";
      }
      // --- AllReduce result
       global_result =
          segment.all_reduce_min(reduction_cl, {.d = {ok, 0, 0, 0, 0, 0, 0, 0}});
    }

    ok = global_result.d[0] == 1;
    double ms = std::chrono::duration<double, std::milli>(
                    std::chrono::steady_clock::now() - t0)
                    .count();
    std::cout << (ok ? "PASS " : "FAIL ") << t.name << "  (" << std::fixed << ms
              << " ms, " << (leader ? "leader" : "follower") << ")\n";

    if (!ok) {
      failed++;
      if (batch) {
        std::cerr << "--- " << t.name << " ---\n";
        arrow::PrettyPrintOptions po;
        (void)arrow::PrettyPrint(*batch, po, &std::cerr);
      }
    }
  }
  return failed;
}
