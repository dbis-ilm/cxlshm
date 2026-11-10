// Path B: scan allocates directly into CXL via CXLMemoryPool, exchange =
// cxl_batch::share() (flush + 64 B offset message), consumer rebuilds the
// batch in place via from_shared() — no payload copy, no IPC encode/decode.
//
// Run per host: ./db-cxl <rank> [num_hosts] [rows_per_rank] [batch_rows] [date_limit]
// rank 0 = leader = consumer, ranks 1..N-1 = producers.

#include <cstdlib>

#include <shm-cxl.hpp>

#include "cxl_arrow_pool.hpp"
#include "cxl_native_arrow.hpp"
#include "lineitem.hpp"
//#include "perf-cpp.hpp"

int main(int argc, char **argv) {
  if (argc < 2) {
    fprintf(stderr, "usage: db-cxl [num_hosts] [rows] [batch] [date_limit]\n");
    return 1;
  }
  int n_hosts = argc > 2 ? atoi(argv[1]) : 2;
  int64_t rows = argc > 3 ? atoll(argv[2]) : 10'000'000;
  int64_t batch = argc > 4 ? atoll(argv[3]) : 8192;
  int32_t date_limit = argc > 5 ? atoi(argv[4]) : poc::DEFAULT_DATE_LIMIT;

  auto opts = CXLSharedSegmentDefaultOptions();
  opts.num_hosts = n_hosts;
  opts.mem.alloc = CXLAllocVariant::Bump;
  opts.mem.size_cl = (1ULL << 32) / 64;
  CXLSharedSegment segment(opts);

  CXLMemoryPool pool(&segment);
  const int64_t num_batches = (rows + batch - 1) / batch;

  //poc::PhaseCounters pc({"instructions", "cycles", "cache-misses", "branch-misses"});
  //auto t = poc::clk::now();
  //pc.start();
  //auto b = gen.next(batch, &pool);
  //pc.stop("scan");
  //t_scan += poc::ms_since(t);

  double t_scan = 0, t_filter = 0, t_share = 0, t_bcast = 0, t_ctrl = 0,
         t_recon = 0, t_agg = 0;
  int64_t ctrl_bytes = 0, n_rows = 0;
  poc::Q1Result res;

  segment.barrier_all();

  if (segment.is_leader() == 0) {
    // shortcut: with n_hosts > 2 the broadcast also reaches the other
    // producers; they never recv, upgrade to point-to-point messaging if
    // the queue semantics become a problem.
    for (int src = 1; src < n_hosts; ++src) {
      for (int64_t i = 0; i < num_batches; ++i) {
        auto t = poc::clk::now();
        auto cl = segment.recv_cacheline();
        t_ctrl += poc::ms_since(t); t = poc::clk::now();

        auto b = cxl_batch::from_shared(cl.d[0], &segment).ValueOrDie();
        t_recon += poc::ms_since(t); t = poc::clk::now();

        poc::agg_update(*b, res);
        t_agg += poc::ms_since(t);
        ctrl_bytes += 64;
        n_rows += b->num_rows();
        // b (and its CXL buffers) must not outlive the producer's segment
        // usage; bump pool never reuses memory so no aliasing in this PoC.
      }
    }
  } else {
    poc::LineitemGen gen(segment.id()-1);
    for (int64_t i = 0; i < num_batches; ++i) {
      auto t = poc::clk::now();
      auto b = gen.next(batch, &pool).ValueOrDie();  // straight onto CXL
      t_scan += poc::ms_since(t); t = poc::clk::now();

      auto f = poc::filter_q1(*b, date_limit, &pool).ValueOrDie();  // CXL -> CXL
      t_filter += poc::ms_since(t); t = poc::clk::now();

      auto off = cxl_batch::share(f, &segment, &pool);  // flush + offset table
      t_share += poc::ms_since(t); t = poc::clk::now();

      Cacheline msg{.d = {off, 0, 0, 0, 0, 0, 0, 0}};
      segment.broadcast_cacheline(&msg);
      t_bcast += poc::ms_since(t);
      ctrl_bytes += 64;
      n_rows += f->num_rows();
    }
  }

  printf("engine,rank,phase,ms,bytes\n");
  poc::csv({"cxl", segment.idx(), "scan_cxl", t_scan, 0});
  poc::csv({"cxl", segment.idx(), "filter_cxl", t_filter, 0});
  poc::csv({"cxl", segment.idx(), "share_flush", t_share, 0});
  poc::csv({"cxl", segment.idx(), "control_msg", t_bcast + t_ctrl, ctrl_bytes});
  poc::csv({"cxl", segment.idx(), "reconstruct_zc", t_recon, 0});
  poc::csv({"cxl", segment.idx(), "aggregate", t_agg, 0});
  poc::csv({"cxl", segment.idx(), "filtered_rows", 0, n_rows});

  //pc.dump("cxl", segment.idx());

  if (segment.is_leader()) {
    poc::print_result(res);
    printf("RESULT_HASH %016lx\n", (unsigned long)poc::result_hash(res));
  }
  return 0;
}
