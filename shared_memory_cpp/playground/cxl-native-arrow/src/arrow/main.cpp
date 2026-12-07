#include <chrono>
#include <cstdlib>
#include <cstring>
#include <iostream>

#include <shm-cxl.hpp>

#include <arrow/api.h>
#include <arrow/memory_pool.h>
#include <arrow/pretty_print.h>

#include "cxl_arrow_cli.hpp"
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

int main(int argc, char **argv) {
  auto cfg = cxl_arrow::CXLArrowCfg::parse(argc, argv);

  auto expected_hosts = cfg.num_hosts;
  size_t total = 1ULL << 32;

  auto opts = CXLSharedSegmentDefaultOptions();
  opts.num_hosts = expected_hosts;
  opts.mem.alloc = CXLAllocVariant::Bump;
  opts.mem.size_cl =
      total /
      64; // How many cachelines we can allocate using the memory manager
  auto segment = CXLSharedSegment(opts);
  // cacheline to coordinate
  auto coordination_cl = segment.next_free_cl();
  // a few cachelines for reduction
  auto reduction_cl = coordination_cl + 1;
  // The rest
  auto start = coordination_cl + 10;

  CXLMemoryPool pool(&segment);

  int failed = 0;
  for (auto &t : poc::tests()) {
    // Init
    segment.barrier_all();

    bool ok = true;
    Cacheline global_result;
    std::shared_ptr<arrow::RecordBatch> batch;
    auto t0 = std::chrono::steady_clock::now();

    if (segment.is_leader()) {
      // --- Build step
      batch = t.build(&pool);
      timed_section(t0, "Build");

      // --- Verify
      uint64_t h = poc::batch_hash(batch.get());
      timed_section(t0, "verify");

      // --- Share prep
      Cacheline test_state{.d = {t.id, h, 0, 0, 0, 0, 0, 0}};
      *coordination_cl = test_state;
      range_flush(coordination_cl, 64);
      segment.barrier_all();
      timed_section(t0, "share prep");

      // --- Share
      auto ref = cxl_arrow_batch::share(batch, &segment, &pool);
      Cacheline cl{.d = {ref, h, 0, 0, 0, 0, 0, 0}};
      segment.broadcast_cacheline(&cl);
      timed_section(t0, "share");

      // --- AllReduce result
      global_result = segment.all_reduce_min(reduction_cl,
                                             {.d = {ok, 0, 0, 0, 0, 0, 0, 0}});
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
        batch = cxl_arrow_batch::from_shared(cl.d[0], &segment).ValueOrDie();
        timed_section(t0, "from shared");

        // --- Verify
        uint64_t h = poc::batch_hash(batch.get());
        timed_section(t0, "verify");
        if (h != coord.d[1]) {
          throw std::runtime_error("hash mismatch");
        }
      } catch (const std::exception &e) {
        ok = false;
        std::cerr << e.what() << "\n";
      }
      // --- AllReduce result
      global_result = segment.all_reduce_min(reduction_cl,
                                             {.d = {ok, 0, 0, 0, 0, 0, 0, 0}});
    }

    ok = global_result.d[0] == 1;
    double ms = std::chrono::duration<double, std::milli>(
                    std::chrono::steady_clock::now() - t0)
                    .count();
    std::cout << (ok ? "PASS " : "FAIL ") << t.name << "  (" << std::fixed << ms
              << " ms, " << (segment.is_leader() ? "leader" : "follower")
              << ")\n";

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
